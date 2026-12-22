//! Git status of the agent directories. A port of workmux `git/status.rs`.
//!
//! A worker thread runs git: the daemon thread never waits for it.

use crate::domain::GitStatus;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// The time between two collections while directories are watched.
const INTERVAL: Duration = Duration::from_secs(5);
/// A cache entry is not used after this time.
const MAX_AGE: Duration = Duration::from_secs(30);

/// The status of each directory that is a git worktree.
pub type Statuses = HashMap<PathBuf, GitStatus>;

/// Run git. It does not take `index.lock`: the git commands of the user
/// must not wait for this monitor.
fn git(dir: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("--no-optional-locks")
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
}

fn capture(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = git(dir, args)?;
    output.status.success().then_some(output.stdout)
}

/// Count the lines of a file as git does. A binary file has 0 lines.
fn count_lines(path: &Path) -> std::io::Result<usize> {
    let mut file = std::fs::File::open(path)?;

    // Binary content: a null byte in the first 8 KB.
    let mut buffer = [0; 8192];
    let n = file.read(&mut buffer)?;
    if buffer[..n].contains(&0) {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(0))?;

    let mut count = 0;
    let mut buf = [0; 32 * 1024];
    let mut last_byte = None;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        count += buf[..n].iter().filter(|&&b| b == b'\n').count();
        last_byte = Some(buf[n - 1]);
    }
    // A last line with no newline is a line.
    if last_byte.is_some_and(|b| b != b'\n') {
        count += 1;
    }
    Ok(count)
}

fn parse_numstat(output: &[u8]) -> (usize, usize) {
    // Only the first two tab fields are used.
    output.split(|b| *b == b'\n').fold((0, 0), |(a, r), line| {
        let mut fields = line.split(|b| *b == b'\t');
        let mut number = || {
            fields
                .next()
                .and_then(|f| std::str::from_utf8(f).ok())
                .and_then(|f| f.parse::<usize>().ok())
                .unwrap_or(0)
        };
        (a + number(), r + number())
    })
}

fn numstat(dir: &Path, revision: &str) -> Option<(usize, usize)> {
    let args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--numstat",
        revision,
    ];
    capture(dir, &args).map(|bytes| parse_numstat(&bytes))
}

/// Lines of the working tree against `HEAD`, with the untracked files.
fn uncommitted_stats(dir: &Path) -> (usize, usize) {
    use std::os::unix::ffi::OsStrExt;
    let (mut added, removed) = numstat(dir, "HEAD").unwrap_or_default();
    if let Some(output) = capture(dir, &["ls-files", "--others", "--exclude-standard", "-z"]) {
        for name in output.split(|b| *b == 0).filter(|name| !name.is_empty()) {
            let path = dir.join(std::ffi::OsStr::from_bytes(name));
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                added += 1;
            } else if let Ok(lines) = count_lines(&path) {
                added += lines;
            }
        }
    }
    (added, removed)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Observation {
    branch: Option<String>,
    ahead: usize,
    behind: usize,
    dirty: bool,
    upstream: bool,
}

/// Parse `git status --porcelain=v2 --branch -z`. Incomplete output gives `None`.
fn observe_status(bytes: &[u8]) -> Option<Observation> {
    let mut observation = Observation::default();
    let mut records = bytes.strip_suffix(&[0])?.split(|b| *b == 0);
    let mut oid = false;
    let mut branch = false;
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix(b"# ") {
            let header = std::str::from_utf8(header).ok()?;
            if let Some(name) = header.strip_prefix("branch.head ") {
                if name.is_empty() {
                    return None;
                }
                branch = true;
                if name != "(detached)" {
                    observation.branch = Some(name.to_owned());
                }
            } else if let Some(value) = header.strip_prefix("branch.oid ") {
                oid = value == "(initial)" || is_oid(value);
            } else if header.starts_with("branch.upstream ") {
                observation.upstream = true;
            } else if let Some(value) = header.strip_prefix("branch.ab ") {
                let (a, b) = value.split_once(' ')?;
                observation.ahead = a.strip_prefix('+')?.parse().ok()?;
                observation.behind = b.strip_prefix('-')?.parse().ok()?;
            }
            continue;
        }
        match record.first() {
            Some(b'1' | b'u' | b'?') => {}
            // A rename has the old name in the next record.
            Some(b'2') => {
                records.next().filter(|name| !name.is_empty())?;
            }
            _ => return None,
        }
        observation.dirty = true;
    }
    (oid && branch).then_some(observation)
}

fn is_oid(s: &str) -> bool {
    s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The default branch: the `HEAD` of `origin`, or `main`, or `master`.
fn default_branch(dir: &Path) -> String {
    if let Some(output) = capture(dir, &["symbolic-ref", "refs/remotes/origin/HEAD"])
        && let Ok(name) = std::str::from_utf8(&output)
        && let Some(branch) = name.trim().strip_prefix("refs/remotes/origin/")
    {
        return branch.to_owned();
    }
    let exists = |name: &str| capture(dir, &["rev-parse", "--verify", "--quiet", name]).is_some();
    if !exists("main") && exists("master") {
        return "master".to_owned();
    }
    "main".to_owned()
}

/// The branch that `branch` is compared with. A workmux worktree records it.
fn discover_base(dir: &Path, branch: &str) -> String {
    let key = format!("branch.{branch}.workmux-base");
    capture(dir, &["config", "--local", &key])
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default_branch(dir))
}

/// A rebase is in progress: the git directory has a rebase state directory.
fn is_rebasing(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        // Linked worktree: `.git` is a file with `gitdir: <path>`.
        let content = std::fs::read_to_string(&dot_git).unwrap_or_default();
        match content.strip_prefix("gitdir: ") {
            Some(gitdir) => dir.join(gitdir.trim()),
            None => return false,
        }
    };
    git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply").is_dir()
}

/// The commit ids of `HEAD` and of the base branch.
fn resolve_commits(dir: &Path, base_branch: &str) -> Option<(String, String)> {
    let base = format!("{base_branch}^{{commit}}");
    let args = [
        "rev-parse",
        "--revs-only",
        "--end-of-options",
        "HEAD^{commit}",
        &base,
    ];
    let text = String::from_utf8(capture(dir, &args)?).ok()?;
    let mut lines = text.lines();
    let head = lines.next()?.to_owned();
    let base = lines.next()?.to_owned();
    (lines.next().is_none() && is_oid(&head) && is_oid(&base)).then_some((head, base))
}

/// Would a merge of `head` into `base` have a conflict?
fn predict_conflict(dir: &Path, base: &str, head: &str) -> Option<bool> {
    let output = git(dir, &["merge-tree", "--write-tree", base, head])?;
    match output.status.code() {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    }
}

/// The results that change only when a commit changes.
struct Entry {
    branch: String,
    base_branch: String,
    found: Instant,
    head: String,
    base: String,
    committed: Option<(usize, usize)>,
    conflict: Option<bool>,
}

#[derive(Default)]
pub struct Cache {
    entries: HashMap<PathBuf, Entry>,
}

/// The status of one worktree root. `None`: not a git worktree, or git failed.
pub fn status(dir: &Path, cache: &mut Cache) -> Option<GitStatus> {
    let observation = dir
        .join(".git")
        .exists()
        .then(|| {
            let args = [
                "status",
                "--porcelain=v2",
                "--branch",
                "--untracked-files=all",
                "-z",
            ];
            observe_status(&capture(dir, &args)?)
        })
        .flatten();
    let Some(observation) = observation else {
        cache.entries.remove(dir);
        return None;
    };
    let mut status = GitStatus {
        ahead: observation.ahead,
        behind: observation.behind,
        is_dirty: observation.dirty,
        branch: observation.branch.clone(),
        has_upstream: observation.upstream,
        is_rebasing: is_rebasing(dir),
        ..Default::default()
    };
    if observation.dirty {
        (status.uncommitted_added, status.uncommitted_removed) = uncommitted_stats(dir);
    }
    let Some(branch) = observation.branch else {
        return Some(status);
    };

    let fresh = cache
        .entries
        .get(dir)
        .filter(|e| e.branch == branch && e.found.elapsed() < MAX_AGE);
    let found = fresh.map_or_else(Instant::now, |e| e.found);
    let base_branch = fresh.map_or_else(|| discover_base(dir, &branch), |e| e.base_branch.clone());
    status.base_branch = base_branch.clone();
    if branch == base_branch {
        cache.entries.remove(dir);
        return Some(status);
    }
    let Some((head, base)) = resolve_commits(dir, &base_branch) else {
        cache.entries.remove(dir);
        return Some(status);
    };
    if !fresh.is_some_and(|e| e.head == head && e.base == base) {
        cache.entries.insert(
            dir.to_path_buf(),
            Entry {
                branch,
                base_branch,
                found,
                head,
                base,
                committed: None,
                conflict: None,
            },
        );
    }
    if let Some(entry) = cache.entries.get_mut(dir) {
        if entry.committed.is_none() {
            entry.committed = numstat(dir, &format!("{}...{}", entry.base, entry.head));
        }
        if entry.conflict.is_none() {
            entry.conflict = predict_conflict(dir, &entry.base, &entry.head);
        }
        (status.lines_added, status.lines_removed) = entry.committed.unwrap_or_default();
        status.has_conflict = entry.conflict.unwrap_or(false);
    }
    Some(status)
}

/// Start the worker. Send the directories to watch; the same list again asks
/// for a collection now. `on_change` gets each result that is different from
/// the last. The worker stops when the sender is gone.
pub fn worker(on_change: impl Fn(Statuses) + Send + 'static) -> Sender<Vec<PathBuf>> {
    let (tx, rx) = mpsc::channel::<Vec<PathBuf>>();
    std::thread::spawn(move || {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut cache = Cache::default();
        let mut last = Statuses::new();
        loop {
            // With no directory there is no timer: no process starts.
            let message = if dirs.is_empty() {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(INTERVAL)
            };
            match message {
                Ok(new) => dirs = rx.try_iter().last().unwrap_or(new),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            cache.entries.retain(|dir, _| dirs.contains(dir));
            let statuses: Statuses = dirs
                .iter()
                .filter_map(|dir| Some((dir.clone(), status(dir, &mut cache)?)))
                .collect();
            if statuses != last {
                last.clone_from(&statuses);
                on_change(statuses);
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        run(tmp.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(tmp.path().join("a.txt"), "1\n2\n3\n").unwrap();
        run(tmp.path(), &["add", "."]);
        run(tmp.path(), &["commit", "-q", "-m", "first"]);
        tmp
    }

    #[test]
    fn a_directory_with_no_repository_has_no_status() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(status(tmp.path(), &mut Cache::default()), None);
    }

    #[test]
    fn a_clean_main_branch() {
        let tmp = repo();
        let status = status(tmp.path(), &mut Cache::default()).unwrap();
        assert_eq!(
            status,
            GitStatus {
                base_branch: "main".into(),
                branch: Some("main".into()),
                ..Default::default()
            }
        );
    }

    #[test]
    fn committed_and_uncommitted_lines_are_counted_apart() {
        let tmp = repo();
        let dir = tmp.path();
        let mut cache = Cache::default();
        run(dir, &["checkout", "-q", "-b", "feat"]);
        std::fs::write(dir.join("a.txt"), "1\n3\nx\ny\n").unwrap();
        run(dir, &["commit", "-q", "-am", "second"]);
        let committed = status(dir, &mut cache).unwrap();
        assert_eq!((committed.lines_added, committed.lines_removed), (2, 1));
        assert!(!committed.is_dirty && !committed.has_conflict);
        assert_eq!(committed.base_branch, "main");

        std::fs::write(dir.join("a.txt"), "1\nx\ny\nz\n").unwrap();
        std::fs::write(dir.join("new.txt"), "a\nb").unwrap();
        let dirty = status(dir, &mut cache).unwrap();
        assert!(dirty.is_dirty);
        assert_eq!((dirty.lines_added, dirty.lines_removed), (2, 1));
        assert_eq!((dirty.uncommitted_added, dirty.uncommitted_removed), (3, 1));

        // A new commit makes the cache entry invalid.
        run(dir, &["add", "."]);
        run(dir, &["commit", "-q", "-m", "third"]);
        let later = status(dir, &mut cache).unwrap();
        assert_eq!((later.lines_added, later.lines_removed), (5, 2));
        assert!(!later.is_dirty);
    }

    #[test]
    fn a_conflict_with_the_base_branch_is_predicted() {
        let tmp = repo();
        let dir = tmp.path();
        run(dir, &["checkout", "-q", "-b", "feat"]);
        std::fs::write(dir.join("a.txt"), "feat\n2\n3\n").unwrap();
        run(dir, &["commit", "-q", "-am", "feat"]);
        run(dir, &["checkout", "-q", "main"]);
        std::fs::write(dir.join("a.txt"), "main\n2\n3\n").unwrap();
        run(dir, &["commit", "-q", "-am", "main"]);
        run(dir, &["checkout", "-q", "feat"]);
        assert!(status(dir, &mut Cache::default()).unwrap().has_conflict);
    }

    #[test]
    fn porcelain_status_is_parsed() {
        let oid = "a".repeat(40);
        let text = format!(
            "# branch.oid {oid}\0# branch.head feat\0# branch.upstream origin/feat\0\
             # branch.ab +2 -1\0? new.txt\0"
        );
        assert_eq!(
            observe_status(text.as_bytes()),
            Some(Observation {
                branch: Some("feat".into()),
                ahead: 2,
                behind: 1,
                dirty: true,
                upstream: true,
            })
        );
        // Cut output is not a status.
        assert_eq!(observe_status(&text.as_bytes()[..text.len() - 1]), None);
        assert_eq!(observe_status(b"# branch.head feat\0"), None);
    }

    #[test]
    fn the_worker_reports_a_change_one_time() {
        let tmp = repo();
        let (tx, rx) = mpsc::channel();
        let dirs = worker(move |statuses| {
            let _ = tx.send(statuses);
        });
        dirs.send(vec![tmp.path().to_path_buf()]).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!first[tmp.path()].is_dirty);

        std::fs::write(tmp.path().join("new.txt"), "a\n").unwrap();
        dirs.send(vec![tmp.path().to_path_buf()]).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(second[tmp.path()].uncommitted_added, 1);

        // The same status again: no report.
        dirs.send(vec![tmp.path().to_path_buf()]).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    }
}
