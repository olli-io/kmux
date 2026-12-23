//! Agent status: the `status` command, the status files, the seen rule.

pub mod inbox;
pub mod setup;

pub use inbox::Inbox;

use crate::domain::{AGENT_ENV, Agent, AgentId, STATUS_DIR_ENV, Status, now_secs};
use crate::tmux::{Snapshot, TmuxCmd, options};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// The status value of a file that reports no status.
const CLEAR: &str = "clear";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusFile {
    pub agent: String,
    pub status: String,
    pub ts: u64,
}

fn parse_state(state: &str) -> Option<Option<Status>> {
    match state {
        "working" => Some(Some(Status::Working)),
        "waiting" => Some(Some(Status::Waiting)),
        "done" => Some(Some(Status::Done)),
        "paused" => Some(Some(Status::Paused)),
        CLEAR => Some(None),
        _ => None,
    }
}

/// Make a directory that only the user can read.
pub fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Write a file with a temporary file in the same directory and a rename.
/// Without `mode`, the umask gives the mode of the file.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // The watcher ignores this name: it does not end in `.json`.
    let tmp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode.unwrap_or(0o666))
        .open(&tmp)?;
    if let Some(mode) = mode {
        // `open` applies the umask to the mode.
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// `kmux status <state>`: for agent hooks. It uses no socket and no tmux,
/// because the agent can run in a sandbox.
pub fn command(state: &str) -> Result<()> {
    let (Some(agent), Some(dir)) = (
        std::env::var_os(AGENT_ENV).filter(|v| !v.is_empty()),
        std::env::var_os(STATUS_DIR_ENV).filter(|v| !v.is_empty()),
    ) else {
        return adopted_command(state);
    };
    let agent = agent.to_string_lossy();
    let id = AgentId::parse(&agent)?;
    write_status(Path::new(&dir), &id, state, now_secs())
}

/// An agent that kmux did not start (`~/.local/bin/agents`) has no kmux
/// environment. The daemon keeps a file that gives the agent id of its tmux
/// pane (`agents::adopt`). `$TMUX` gives the tmux server; tmux does not run.
/// Without that file this does nothing.
fn adopted_command(state: &str) -> Result<()> {
    let Some(pane) = std::env::var_os("TMUX_PANE") else {
        return Ok(());
    };
    let dir = crate::config::Config::load()
        .unwrap_or_default()
        .status_dir(&crate::tmux::socket_from_env());
    let Some(id) = crate::features::agents::adopt::agent_of_pane(&dir, &pane.to_string_lossy())
    else {
        return Ok(());
    };
    write_status(&dir, &id, state, now_secs())
}

/// Write the status file. A report of the same state does not change the
/// file, thus `ts` is the time of the change.
pub fn write_status(dir: &Path, id: &AgentId, state: &str, ts: u64) -> Result<()> {
    anyhow::ensure!(parse_state(state).is_some(), "unknown status '{state}'");
    make_private_dir(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let path = dir.join(format!("{}.json", id.file_stem()));
    if let Ok(old) = std::fs::read(&path)
        && let Ok(old) = serde_json::from_slice::<StatusFile>(&old)
        && old.agent == id.as_str()
        && old.status == state
    {
        return Ok(());
    }
    let file = StatusFile {
        agent: id.to_string(),
        status: state.to_string(),
        ts,
    };
    write_atomic(&path, &serde_json::to_vec(&file)?, Some(0o600))
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn is_seen(seen: u64, status_ts: u64) -> bool {
    seen > status_ts
}

pub fn merge(agents: &mut [Agent], snap: &Snapshot, inbox: &Inbox) {
    for agent in agents {
        if let Some(entry) = inbox.get(&agent.id) {
            agent.status = entry.status;
            agent.status_ts = entry.ts;
        }
        let seen = snap
            .panes
            .iter()
            .find(|p| p.id == agent.pane)
            .map_or(0, |p| p.seen);
        agent.seen = is_seen(seen, agent.status_ts);
    }
}

/// The name of the UI window (8.3).
pub fn window_name(waiting_not_seen: usize) -> String {
    if waiting_not_seen == 0 {
        options::UI_SESSION.to_string()
    } else {
        format!("{} [{waiting_not_seen}!]", options::UI_SESSION)
    }
}

/// The commands that set `@kmux_seen` (7.1) and the window name (8.3).
/// Pure: the result is empty when the snapshot is correct already.
pub fn marks(snap: &Snapshot, inbox: &Inbox, now: u64) -> Vec<TmuxCmd> {
    let mut cmds = Vec::new();
    let Some(ui) = snap.ui() else {
        return cmds;
    };

    // The user sees the agent on view when the UI session has a client. The
    // client of `kmux slot` is a terminal of the user.
    let watched = snap
        .on_view()
        .filter(|_| snap.slot_tty.is_some() || snap.session_clients(ui.session_id) > 0);
    if let Some(pane) = watched
        && let Some(entry) = pane.agent.as_ref().and_then(|id| inbox.get(id))
        && !is_seen(pane.seen, entry.ts)
    {
        let seen = now.max(entry.ts + 1);
        cmds.push(TmuxCmd::set_pane_option(
            &pane.id,
            options::SEEN,
            &seen.to_string(),
        ));
    }

    let waiting = snap
        .agents()
        .filter(|pane| watched.is_none_or(|w| w.id != pane.id))
        .filter(|pane| {
            pane.agent
                .as_ref()
                .and_then(|id| inbox.get(id))
                .is_some_and(|e| e.status == Some(Status::Waiting) && !is_seen(pane.seen, e.ts))
        })
        .count();
    let name = window_name(waiting);
    if ui.window_name != name {
        cmds.push(TmuxCmd::new(["rename-window", "-t", ui.window_id, &name]));
    }
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::snapshot::fixture::*;

    const A: &str = "claude:/home/u/a";
    const B: &str = "pi:/home/u/b";

    fn id(s: &str) -> AgentId {
        AgentId::parse(s).unwrap()
    }

    fn inbox_with(entries: &[(&str, &str, u64)]) -> (tempfile::TempDir, Inbox) {
        let tmp = tempfile::tempdir().unwrap();
        for (agent, state, ts) in entries {
            write_status(tmp.path(), &id(agent), state, *ts).unwrap();
        }
        let mut inbox = Inbox::new(tmp.path().to_path_buf());
        inbox.rescan();
        (tmp, inbox)
    }

    #[test]
    fn status_file_format() {
        let tmp = tempfile::tempdir().unwrap();
        write_status(tmp.path(), &id(A), "working", 1766400000).unwrap();
        let path = tmp.path().join(format!("{}.json", id(A).file_stem()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"agent":"claude:/home/u/a","status":"working","ts":1766400000}"#
        );
        // The same state keeps the time of the change.
        write_status(tmp.path(), &id(A), "working", 1766400099).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("1766400000")
        );
        write_status(tmp.path(), &id(A), "done", 1766400099).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("1766400099")
        );
        assert!(write_status(tmp.path(), &id(A), "bogus", 1).is_err());
        // No temporary file stays.
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn seen_is_set_for_the_agent_on_view_with_a_client() {
        let (_tmp, inbox) = inbox_with(&[(A, "done", 100)]);
        let mut snap = Snapshot {
            panes: vec![
                sidebar("%1"),
                stand_in("%2", "$a"),
                in_ui(agent("%3", "$a", A)),
            ],
            ..Default::default()
        };
        // No client on the UI session: nobody sees it.
        assert!(marks(&snap, &inbox, 500).is_empty());
        snap.clients.push(client("$ui"));
        let cmds = marks(&snap, &inbox, 500);
        assert_eq!(
            cmds[0].args,
            ["set-option", "-p", "-t", "%3", "@kmux_seen", "500"]
        );
        snap.panes[2].seen = 500;
        assert!(marks(&snap, &inbox, 600).is_empty());
    }

    #[test]
    fn window_name_counts_waiting_agents_that_are_not_seen() {
        let (_tmp, inbox) = inbox_with(&[(A, "waiting", 100), (B, "waiting", 100)]);
        let mut snap = Snapshot {
            panes: vec![
                sidebar("%1"),
                slot("%2"),
                agent("%3", "$a", A),
                agent("%4", "$b", B),
            ],
            ..Default::default()
        };
        let cmds = marks(&snap, &inbox, 500);
        assert_eq!(cmds[0].args, ["rename-window", "-t", "@ui", "kmux [2!]"]);
        snap.panes[2].seen = 200;
        for pane in &mut snap.panes {
            if pane.ui {
                pane.window_name = "kmux [2!]".to_string();
            }
        }
        let cmds = marks(&snap, &inbox, 500);
        assert_eq!(cmds[0].args, ["rename-window", "-t", "@ui", "kmux [1!]"]);
    }

    #[test]
    fn the_states_of_the_status_command_are_known() {
        assert_eq!(parse_state("paused"), Some(Some(Status::Paused)));
        assert_eq!(parse_state("clear"), Some(None));
        assert_eq!(parse_state("stopped"), None);
    }

    #[test]
    fn merge_sets_status_and_seen() {
        let (_tmp, inbox) = inbox_with(&[(A, "done", 100)]);
        let mut pane = agent("%3", "$a", A);
        pane.seen = 150;
        let snap = Snapshot {
            panes: vec![pane],
            ..Default::default()
        };
        let mut agents = vec![Agent {
            id: id(A),
            kind: crate::domain::Kind::Claude,
            dir: "/home/u/a".into(),
            project: "a".into(),
            worktree: None,
            pane: "%3".into(),
            title: String::new(),
            status: None,
            status_ts: 0,
            seen: false,
            external_clients: 0,
            sandbox: None,
            git: None,
        }];
        merge(&mut agents, &snap, &inbox);
        assert_eq!(agents[0].status, Some(Status::Done));
        assert_eq!(agents[0].status_ts, 100);
        assert!(agents[0].seen);
    }
}
