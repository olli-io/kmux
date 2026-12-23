//! The status directory: read the files, watch for changes.

use super::{StatusFile, make_private_dir, parse_state};
use crate::domain::{AgentId, Status};
use anyhow::Result;
use notify::{Config, EventKind, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A status file is small. A larger file is not one of ours.
const MAX_FILE: u64 = 4096;
/// The file of an agent that is gone stays for this time, because a new agent
/// can write its file before its pane has its options.
const GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub status: Option<Status>,
    pub ts: u64,
}

pub struct Inbox {
    dir: PathBuf,
    entries: HashMap<AgentId, Entry>,
    /// The rejected files of the last scan: each is logged one time.
    rejected: HashSet<PathBuf>,
}

/// Read one status file. The content is data only. A file that does not
/// parse, or whose name is not the hash of its agent id, is rejected.
fn read_file(path: &Path) -> Option<(AgentId, Entry)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let file: StatusFile = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let id = AgentId::parse(&file.agent).ok()?;
    if path.file_stem()?.to_str()? != id.file_stem() {
        return None;
    }
    let status = parse_state(&file.status)?;
    Some((
        id,
        Entry {
            status,
            ts: file.ts,
        },
    ))
}

fn status_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect()
}

impl Inbox {
    pub fn new(dir: PathBuf) -> Self {
        Inbox {
            dir,
            entries: HashMap::new(),
            rejected: HashSet::new(),
        }
    }

    pub fn rescan(&mut self) {
        let mut rejected = HashSet::new();
        self.entries.clear();
        for path in status_files(&self.dir) {
            if let Some((id, entry)) = read_file(&path) {
                self.entries.insert(id, entry);
            } else {
                if !self.rejected.contains(&path) {
                    tracing::warn!("rejected status file {}", path.display());
                }
                rejected.insert(path);
            }
        }
        self.rejected = rejected;
    }

    pub fn get(&self, id: &AgentId) -> Option<&Entry> {
        self.entries.get(id)
    }

    /// Delete the file of each agent that is gone.
    pub fn prune(&mut self, live: &HashSet<AgentId>) {
        let gone: Vec<AgentId> = self
            .entries
            .keys()
            .filter(|id| !live.contains(id))
            .cloned()
            .collect();
        for id in gone {
            let path = self.dir.join(format!("{}.json", id.file_stem()));
            let old = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_none_or(|age| age >= GRACE);
            if old {
                let _ = std::fs::remove_file(&path);
                self.entries.remove(&id);
            }
        }
    }
}

/// Watch the status directory. `on_change` runs on a thread of the watcher.
/// Keep the returned watcher: the watch stops when it is dropped.
pub fn watch(dir: &Path, on_change: impl Fn() + Send + 'static) -> Result<RecommendedWatcher> {
    make_private_dir(dir)?;
    let handler = move |event: notify::Result<notify::Event>| {
        let relevant = match &event {
            // The daemon reads the files on each change: if a read were a
            // change, the daemon would never be idle.
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => false,
            // A temporary file is not a change. Its rename to `*.json` is.
            Ok(event) => event
                .paths
                .iter()
                .any(|p| p.extension().is_some_and(|e| e == "json")),
            Err(_) => true,
        };
        if relevant {
            on_change();
        }
    };
    let config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut watcher = RecommendedWatcher::new(handler, config)?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::status::write_status;

    fn id(s: &str) -> AgentId {
        AgentId::parse(s).unwrap()
    }

    #[test]
    fn reads_valid_files_and_rejects_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let a = id("claude:/a");
        write_status(tmp.path(), &a, "waiting", 7).unwrap();
        write_status(tmp.path(), &id("pi:/b"), "clear", 8).unwrap();
        std::fs::write(tmp.path().join("bad.json"), "{not json").unwrap();
        // A valid body under a wrong name.
        std::fs::write(
            tmp.path().join("0000.json"),
            r#"{"agent":"claude:/c","status":"done","ts":1}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path()
                .join(format!("{}.json", id("claude:/d").file_stem())),
            r#"{"agent":"claude:/d","status":"rm -rf","ts":1}"#,
        )
        .unwrap();

        let mut inbox = Inbox::new(tmp.path().to_path_buf());
        inbox.rescan();
        assert_eq!(
            inbox.get(&a),
            Some(&Entry {
                status: Some(Status::Waiting),
                ts: 7
            })
        );
        assert_eq!(inbox.get(&id("pi:/b")).unwrap().status, None);
        assert!(inbox.get(&id("claude:/c")).is_none());
        assert!(inbox.get(&id("claude:/d")).is_none());
    }

    #[test]
    fn prune_deletes_only_the_old_file_of_a_gone_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let a = id("claude:/a");
        write_status(tmp.path(), &a, "done", 7).unwrap();
        let mut inbox = Inbox::new(tmp.path().to_path_buf());
        inbox.rescan();
        inbox.prune(&HashSet::new());
        assert!(
            inbox.get(&a).is_some(),
            "a new file stays for the grace time"
        );

        let path = tmp.path().join(format!("{}.json", a.file_stem()));
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - GRACE * 2).unwrap();
        inbox.prune(&HashSet::from([a.clone()]));
        assert!(inbox.get(&a).is_some() && path.exists(), "a live agent");
        inbox.prune(&HashSet::new());
        assert!(inbox.get(&a).is_none() && !path.exists(), "a gone agent");
    }

    #[test]
    fn a_server_does_not_touch_the_files_of_a_different_server() {
        use crate::features::agents::adopt::{PaneMap, agent_of_pane, write_pane_map};
        let tmp = tempfile::tempdir().unwrap();
        let config =
            crate::config::Config::parse(&format!("status_dir: {}\n", tmp.path().display()))
                .unwrap();
        let [a, b] = ["/tmp/a", "/tmp/b"].map(|socket| config.status_dir(Path::new(socket)));
        assert_ne!(a, b);
        // The two servers have an agent in a pane `%5`.
        let agent = id("claude:/x");
        let file = |dir: &Path| dir.join(format!("{}.json", agent.file_stem()));
        for dir in [&a, &b] {
            write_status(dir, &agent, "done", 7).unwrap();
            let status = std::fs::File::options()
                .write(true)
                .open(file(dir))
                .unwrap();
            status.set_modified(SystemTime::now() - GRACE * 2).unwrap();
            write_pane_map(dir, &PaneMap::from([("5".into(), agent.to_string())])).unwrap();
        }

        // The agent of server A stops.
        let mut inbox = Inbox::new(a.clone());
        inbox.rescan();
        inbox.prune(&HashSet::new());
        write_pane_map(&a, &PaneMap::new()).unwrap();
        assert!(!file(&a).exists());
        assert!(agent_of_pane(&a, "%5").is_none());
        assert!(file(&b).exists());
        assert_eq!(agent_of_pane(&b, "%5"), Some(agent.clone()));
    }

    #[test]
    fn watcher_reports_a_new_status_file_but_not_a_read() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _watcher = watch(tmp.path(), move || {
            let _ = tx.send(());
        })
        .unwrap();
        write_status(tmp.path(), &id("claude:/a"), "working", 1).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
        Inbox::new(tmp.path().to_path_buf()).rescan();
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
}
