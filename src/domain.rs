//! Core types: `Kind`, `AgentId`, `Status`, `Agent`, and the directory rules.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// The environment variable that selects the tmux socket. It comes before `$TMUX`.
pub const TMUX_SOCKET_ENV: &str = "KMUX_TMUX_SOCKET";
/// The environment of an agent, for its status hook: the agent id, and the
/// directory of the status files.
pub const AGENT_ENV: &str = "KMUX_AGENT";
pub const STATUS_DIR_ENV: &str = "KMUX_STATUS_DIR";

#[derive(Debug, thiserror::Error)]
pub enum DomainError {
    #[error("unknown agent kind '{0}' (use claude, opencode or pi)")]
    UnknownKind(String),
    #[error("invalid agent id '{0}'")]
    InvalidId(String),
    #[error("cannot use directory {0}: {1}")]
    Directory(PathBuf, std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Claude,
    Opencode,
    Pi,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Claude, Kind::Opencode, Kind::Pi];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Opencode => "opencode",
            Kind::Pi => "pi",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Kind {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "claude" => Ok(Kind::Claude),
            "opencode" => Ok(Kind::Opencode),
            "pi" => Ok(Kind::Pi),
            other => Err(DomainError::UnknownKind(other.to_string())),
        }
    }
}

/// Linux adds this to the path of a program whose file was replaced.
const DELETED: &str = " (deleted)";

fn without_deleted(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_suffix(DELETED)) {
        Some(path) => PathBuf::from(path),
        None => path,
    }
}

/// The path of this program. After an install, a process that still runs
/// (the daemon) has the path of the old file with ` (deleted)` at the end:
/// the result is then the path of the new file.
pub fn self_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(without_deleted)
}

/// `<kind>:<canonical absolute directory>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentId(String);

impl AgentId {
    pub fn new(kind: Kind, dir: &Path) -> Self {
        AgentId(format!("{kind}:{}", dir.display()))
    }

    pub fn parse(s: &str) -> Result<Self, DomainError> {
        let invalid = || DomainError::InvalidId(s.to_string());
        let (kind, dir) = s.split_once(':').ok_or_else(invalid)?;
        kind.parse::<Kind>().map_err(|_| invalid())?;
        if !dir.starts_with('/') {
            return Err(invalid());
        }
        Ok(AgentId(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name of the status file of this agent, without the extension.
    pub fn file_stem(&self) -> String {
        Sha256::digest(self.0.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Working,
    Waiting,
    Done,
    /// The user interrupted the turn.
    Paused,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Working => "working",
            Status::Waiting => "waiting",
            Status::Done => "done",
            Status::Paused => "paused",
        }
    }
}

/// The git status of a worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    pub ahead: usize,
    pub behind: usize,
    /// Changes that are not committed (staged, not staged or untracked).
    pub is_dirty: bool,
    /// Lines added in commits (`base...HEAD`).
    pub lines_added: usize,
    /// Lines removed in commits (`base...HEAD`).
    pub lines_removed: usize,
    /// Lines added and not committed (working tree and untracked files).
    pub uncommitted_added: usize,
    pub uncommitted_removed: usize,
    /// The branch that the commits are compared with.
    pub base_branch: String,
    /// `None`: detached `HEAD`.
    pub branch: Option<String>,
    pub has_upstream: bool,
    pub is_rebasing: bool,
}

/// One agent as the daemon publishes it. The field names are the same as the
/// workmux `AgentPane` names where the meaning is the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub id: AgentId,
    pub kind: Kind,
    pub dir: PathBuf,
    pub project: String,
    pub worktree: Option<String>,
    pub pane: String,
    pub title: String,
    pub status: Option<Status>,
    pub status_ts: u64,
    pub seen: bool,
    pub external_clients: u32,
    /// The sandbox that the agent runs in, for example `srt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// `None`: the directory is not a git worktree, or no status is known yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitStatus>,
}

impl Agent {
    /// Sort group of section 8.1: waiting, done not seen, working, others.
    pub fn group(&self) -> u8 {
        match self.status {
            Some(Status::Waiting) => 0,
            Some(Status::Done) if !self.seen => 1,
            Some(Status::Working) => 2,
            _ => 3,
        }
    }

    /// The name for the picker and the question before a kill.
    pub fn label(&self) -> String {
        match &self.worktree {
            Some(worktree) => format!("{}@{worktree}", self.project),
            None => self.project.clone(),
        }
    }

    /// The kind, with the sandbox if the agent has one.
    pub fn kind_text(&self) -> String {
        match &self.sandbox {
            Some(sandbox) => format!("{} · {sandbox}", self.kind),
            None => self.kind.to_string(),
        }
    }
}

/// Sort agents as the sidebar shows them: by group, then most recent first.
pub fn sort_agents(agents: &mut [Agent]) {
    agents.sort_by(|a, b| {
        a.group()
            .cmp(&b.group())
            .then(b.status_ts.cmp(&a.status_ts))
            .then(a.id.cmp(&b.id))
    });
}

/// Where an agent directory is in a git repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// The worktree root, canonical. This is the agent directory.
    pub dir: PathBuf,
    /// The root of the main worktree. Equal to `dir` if there is no linked worktree.
    pub main: PathBuf,
    pub project: String,
    pub worktree: Option<String>,
}

impl Location {
    /// Resolve a directory to its worktree root. A directory that is not in a
    /// git repository is its own root.
    pub fn resolve(dir: &Path) -> Result<Self, DomainError> {
        let dir =
            std::fs::canonicalize(dir).map_err(|e| DomainError::Directory(dir.to_path_buf(), e))?;
        if !dir.is_dir() {
            return Err(DomainError::Directory(
                dir,
                std::io::Error::other("not a directory"),
            ));
        }
        Ok(Self::of_canonical(&dir))
    }

    /// `resolve`, with the current directory as the default.
    pub fn locate(dir: Option<&Path>) -> Result<Self, DomainError> {
        Self::resolve(dir.unwrap_or(Path::new(".")))
    }

    /// The same as `resolve`, for a directory that is canonical already.
    pub fn of_canonical(dir: &Path) -> Self {
        for root in dir.ancestors() {
            let dot_git = root.join(".git");
            if dot_git.is_dir() {
                return Self::plain(root);
            }
            if dot_git.is_file() {
                return match linked_worktree(root, &dot_git) {
                    Some((main, name)) => Location {
                        dir: root.to_path_buf(),
                        project: base_name(&main),
                        main,
                        worktree: Some(name),
                    },
                    None => Self::plain(root),
                };
            }
        }
        Self::plain(dir)
    }

    fn plain(root: &Path) -> Self {
        Location {
            dir: root.to_path_buf(),
            main: root.to_path_buf(),
            project: base_name(root),
            worktree: None,
        }
    }
}

fn base_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Read a `.git` file. A linked worktree has `gitdir: <main>/.git/worktrees/<name>`.
fn linked_worktree(root: &Path, dot_git: &Path) -> Option<(PathBuf, String)> {
    let content = std::fs::read_to_string(dot_git).ok()?;
    let gitdir = content.lines().find_map(|l| l.strip_prefix("gitdir:"))?;
    let gitdir = root.join(gitdir.trim());
    let name = gitdir.file_name()?.to_string_lossy().into_owned();
    let worktrees = gitdir.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let git = worktrees.parent()?;
    if git.file_name()? != ".git" {
        return None;
    }
    let main = git.parent()?;
    let main = std::fs::canonicalize(main).unwrap_or_else(|_| main.to_path_buf());
    Some((main, name))
}

/// Replace the home directory prefix with `~`.
pub fn tilde(path: &Path) -> String {
    if let Some(home) = home::home_dir()
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

/// The mark of the agent kind in a session name, as in `~/.local/bin/agents`.
pub fn marker(kind: Kind) -> &'static str {
    match kind {
        Kind::Claude => "[CC]",
        Kind::Opencode => "[OC]",
        Kind::Pi => "[PI]",
    }
}

/// tmux replaces `.` and `:` in a session name. Do the same, so that the
/// name is equal to the name that tmux gives.
fn safe(name: &str) -> String {
    name.replace(['.', ':'], "_")
}

/// `proj-feat` in the project `proj` gives `feat`.
fn segment<'a>(worktree_dir: &'a str, project: &str) -> &'a str {
    match worktree_dir.strip_prefix(project) {
        Some(rest) if rest.len() > 1 && rest.starts_with(['.', '_', '-']) => &rest[1..],
        _ => worktree_dir,
    }
}

/// `~`, and `~/.config` with its subfolders: the work tree of the bare
/// `~/.dotfiles.git` repository.
fn is_dotfiles(dir: &Path) -> bool {
    home::home_dir().is_some_and(|home| dir == home || dir.starts_with(home.join(".config")))
}

/// The session name syntax of `~/.local/bin/agents`:
/// `<marker><main worktree with ~>[@<worktree>]`, for example
/// `[CC]~/git/proj@feat`. A directory in no git repository gives
/// `<marker>[∅]<dir>`, but the dotfiles directories give
/// `<marker>[dotfiles]<dir>`. `[*]` after the marker is the mark of a
/// sandboxed agent. The name is for people only.
pub fn home_session_name(kind: Kind, location: &Location, sandboxed: bool) -> String {
    let mark = format!("{}{}", marker(kind), if sandboxed { "[*]" } else { "" });
    if location.worktree.is_some() {
        let wt = base_name(&location.dir);
        let wt = segment(&wt, &location.project).to_string();
        return format!("{mark}{}@{}", safe(&tilde(&location.main)), safe(&wt));
    }
    let dir = safe(&tilde(&location.dir));
    if location.dir.join(".git").exists() {
        format!("{mark}{dir}")
    } else if is_dotfiles(&location.dir) {
        format!("{mark}[dotfiles]{dir}")
    } else {
        format!("{mark}[∅]{dir}")
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_of_a_replaced_program_has_no_deleted_mark() {
        assert_eq!(
            without_deleted(PathBuf::from("/bin/kmux (deleted)")),
            Path::new("/bin/kmux")
        );
        assert_eq!(
            without_deleted(PathBuf::from("/bin/kmux")),
            Path::new("/bin/kmux")
        );
    }

    #[test]
    fn id_round_trip() {
        let id = AgentId::new(Kind::Claude, Path::new("/home/u/git/app"));
        assert_eq!(id.as_str(), "claude:/home/u/git/app");
        assert_eq!(AgentId::parse(id.as_str()).unwrap(), id);
        assert!(AgentId::parse("vim:/x").is_err());
        assert!(AgentId::parse("claude:relative").is_err());
        assert_eq!(id.file_stem().len(), 64);
    }

    #[test]
    fn subdirectory_resolves_to_worktree_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        let loc = Location::resolve(&root.join("src/deep")).unwrap();
        assert_eq!(loc.dir, std::fs::canonicalize(&root).unwrap());
        assert_eq!(loc.project, "app");
        assert_eq!(loc.worktree, None);
    }

    #[test]
    fn linked_worktree_has_main_and_name() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("app");
        let wt = tmp.path().join("app-feat");
        std::fs::create_dir_all(main.join(".git/worktrees/feat")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}/.git/worktrees/feat\n", main.display()),
        )
        .unwrap();
        let loc = Location::resolve(&wt).unwrap();
        assert_eq!(loc.project, "app");
        assert_eq!(loc.worktree.as_deref(), Some("feat"));
        assert_eq!(loc.main, std::fs::canonicalize(&main).unwrap());
        let name = home_session_name(Kind::Pi, &loc, false);
        assert!(name.starts_with("[PI]"), "{name}");
        assert!(name.ends_with("app@feat"), "{name}");
    }

    #[test]
    fn session_names_have_the_agents_syntax() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("my.app");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let loc = Location::resolve(&root).unwrap();
        let name = home_session_name(Kind::Claude, &loc, false);
        assert!(
            name.starts_with("[CC]/") || name.starts_with("[CC]~"),
            "{name}"
        );
        assert!(name.ends_with("my_app"), "{name}");

        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let loc = Location::resolve(&plain).unwrap();
        let name = home_session_name(Kind::Opencode, &loc, false);
        assert!(name.starts_with("[OC][∅]"), "{name}");

        assert_eq!(segment("proj-feat", "proj"), "feat");
        assert_eq!(segment("other", "proj"), "other");
    }

    #[test]
    fn directory_without_git_is_its_own_root() {
        let tmp = tempfile::tempdir().unwrap();
        let loc = Location::resolve(tmp.path()).unwrap();
        assert_eq!(loc.dir, std::fs::canonicalize(tmp.path()).unwrap());
    }

    fn agent(id: &str, status: Option<Status>, ts: u64, seen: bool) -> Agent {
        Agent {
            id: AgentId::parse(id).unwrap(),
            kind: Kind::Claude,
            dir: PathBuf::from("/x"),
            project: "x".into(),
            worktree: None,
            pane: "%1".into(),
            title: String::new(),
            status,
            status_ts: ts,
            seen,
            external_clients: 0,
            sandbox: None,
            git: None,
        }
    }

    #[test]
    fn sort_order_is_waiting_done_working_others() {
        let mut agents = vec![
            agent("claude:/none", None, 0, false),
            agent("claude:/working", Some(Status::Working), 5, false),
            agent("claude:/done-seen", Some(Status::Done), 9, true),
            agent("claude:/done-old", Some(Status::Done), 1, false),
            agent("claude:/done-new", Some(Status::Done), 2, false),
            agent("claude:/waiting", Some(Status::Waiting), 3, false),
        ];
        sort_agents(&mut agents);
        let order: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            order,
            [
                "claude:/waiting",
                "claude:/done-new",
                "claude:/done-old",
                "claude:/working",
                "claude:/done-seen",
                "claude:/none",
            ]
        );
    }
}
