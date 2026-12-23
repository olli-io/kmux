//! Adopt the agents that `~/.local/bin/agents` started.
//!
//! Such an agent has a session with the name syntax of `agents`
//! (`[CC]~/git/app`), but no kmux pane options and no kmux environment.
//! The daemon gives its pane the options. The status hook of such an agent
//! knows only `TMUX_PANE`, thus the daemon also keeps a file for each agent
//! pane that gives the agent id: `<status dir>/panes/<pane number>`.

use crate::domain::{AgentId, Kind, marker};
use crate::tmux::{Snapshot, TmuxCmd, options};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// The kind from the marker at the start of a session name.
fn kind_of(session_name: &str) -> Option<Kind> {
    Kind::ALL
        .into_iter()
        .find(|kind| session_name.starts_with(marker(*kind)))
}

/// The sandbox of `agents`.
const SANDBOX: &str = "srt";

/// `agents` puts `[*]` after the marker of a sandboxed agent.
fn sandboxed(session_name: &str) -> bool {
    session_name
        .get(4..)
        .is_some_and(|rest| rest.starts_with("[*]"))
}

fn mark_home(session_id: &str) -> TmuxCmd {
    TmuxCmd::new(["set-option", "-t", session_id, options::HOME, "1"])
}

/// The commands that make an agent of the first plain pane of each session
/// that has the name of an `agents` session. A session is adopted one time:
/// after its agent stops, a pane that is left is a shell of the user. Pure:
/// the result is empty when there is nothing to adopt.
pub fn cmds(snap: &Snapshot) -> Vec<TmuxCmd> {
    let mut used: HashSet<AgentId> = snap.panes.iter().filter_map(|p| p.agent.clone()).collect();
    // A session that has an agent pane already is complete.
    let mut done: HashSet<&str> = snap
        .panes
        .iter()
        // The home session of the agent on view has the slot pane.
        .filter(|p| p.agent.is_some() || p.role.is_some())
        .map(|p| p.session_id.as_str())
        .collect();
    let mut cmds = Vec::new();
    // `agents` can set the pane options itself.
    let mut marked = HashSet::new();
    for pane in snap.agents().filter(|p| !p.ui && !p.home) {
        if kind_of(&pane.session_name).is_some() && marked.insert(&pane.session_id) {
            cmds.push(mark_home(&pane.session_id));
        }
    }
    for pane in &snap.panes {
        if pane.agent.is_some()
            || pane.role.is_some()
            || pane.ui
            || pane.workmux_sidebar
            || pane.dead
            || pane.home
            || done.contains(pane.session_id.as_str())
        {
            continue;
        }
        let Some(kind) = kind_of(&pane.session_name) else {
            continue;
        };
        let dir = Path::new(&pane.session_path);
        if !dir.is_absolute() {
            continue;
        }
        let id = AgentId::new(kind, dir);
        // A sandboxed agent (`[CC][*]`) and a bare agent of one directory have the same id.
        // The first one is the agent.
        if !used.insert(id.clone()) {
            continue;
        }
        done.insert(&pane.session_id);
        cmds.push(TmuxCmd::set_pane_option(
            &pane.id,
            options::AGENT,
            id.as_str(),
        ));
        cmds.push(TmuxCmd::set_pane_option(
            &pane.id,
            options::KIND,
            kind.as_str(),
        ));
        cmds.push(TmuxCmd::set_pane_option(
            &pane.id,
            options::DIR,
            &pane.session_path,
        ));
        cmds.push(mark_home(&pane.session_id));
        if sandboxed(&pane.session_name) {
            cmds.push(TmuxCmd::set_pane_option(
                &pane.id,
                options::SANDBOX,
                SANDBOX,
            ));
        }
    }
    cmds
}

/// Pane number -> agent id, for each agent pane.
pub type PaneMap = BTreeMap<String, String>;

pub fn pane_map(snap: &Snapshot) -> PaneMap {
    snap.agents()
        .filter_map(|p| {
            let number = p.id.strip_prefix('%')?;
            Some((number.to_string(), p.agent.as_ref()?.to_string()))
        })
        .collect()
}

pub fn panes_dir(status_dir: &Path) -> PathBuf {
    status_dir.join("panes")
}

/// Make the files of `<status dir>/panes` equal to the map.
pub fn write_pane_map(status_dir: &Path, map: &PaneMap) -> std::io::Result<()> {
    let dir = panes_dir(status_dir);
    crate::features::status::make_private_dir(&dir)?;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        if !map.contains_key(entry.file_name().to_string_lossy().as_ref()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    for (number, id) in map {
        let path = dir.join(number);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == *id) {
            continue;
        }
        let tmp = dir.join(format!(".tmp-{number}"));
        std::fs::write(&tmp, id)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(())
}

/// The agent id of a pane (`TMUX_PANE`, for example `%5`), from the files.
pub fn agent_of_pane(status_dir: &Path, pane: &str) -> Option<AgentId> {
    let number = pane.strip_prefix('%')?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let text = std::fs::read_to_string(panes_dir(status_dir).join(number)).ok()?;
    AgentId::parse(text.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::Pane;
    use crate::tmux::snapshot::fixture::*;

    fn named(mut pane: Pane, name: &str, path: &str) -> Pane {
        pane.session_name = name.to_string();
        pane.session_path = path.to_string();
        pane
    }

    fn snap(panes: Vec<Pane>) -> Snapshot {
        Snapshot {
            panes,
            ..Default::default()
        }
    }

    fn args(cmds: &[TmuxCmd]) -> Vec<String> {
        cmds.iter().map(|c| c.args.join(" ")).collect()
    }

    #[test]
    fn a_session_with_an_agents_name_is_adopted() {
        let s = snap(vec![
            named(pane("%1", "$a", "@a"), "[CC]~/git/app", "/home/u/git/app"),
            named(pane("%2", "$b", "@b"), "work", "/home/u"),
        ]);
        assert_eq!(
            args(&cmds(&s)),
            [
                "set-option -p -t %1 @kmux_agent claude:/home/u/git/app",
                "set-option -p -t %1 @kmux_kind claude",
                "set-option -p -t %1 @kmux_dir /home/u/git/app",
                "set-option -t $a @kmux_home 1",
            ]
        );
    }

    #[test]
    fn only_one_pane_of_a_session_and_one_agent_for_each_id() {
        let mut sidebar = named(pane("%1", "$a", "@a"), "[PI]~/x", "/home/u/x");
        sidebar.workmux_sidebar = true;
        let s = snap(vec![
            sidebar,
            named(pane("%2", "$a", "@a"), "[PI]~/x", "/home/u/x"),
            named(pane("%3", "$a", "@a"), "[PI]~/x", "/home/u/x"),
            // The sandboxed agent of the same directory.
            named(pane("%4", "$b", "@b"), "[PI][*]~/x", "/home/u/x"),
        ]);
        let got = args(&cmds(&s));
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(got[..3].iter().all(|c| c.contains("-t %2 ")), "{got:?}");
    }

    #[test]
    fn a_session_with_the_sandbox_mark_gets_the_sandbox_option() {
        let s = snap(vec![named(
            pane("%1", "$a", "@a"),
            "[CC][*]~/git/app",
            "/home/u/git/app",
        )]);
        assert_eq!(
            args(&cmds(&s)).last().unwrap(),
            "set-option -p -t %1 @kmux_sandbox srt"
        );
    }

    #[test]
    fn an_agent_that_exists_is_not_adopted_again() {
        let mut s = snap(vec![named(
            agent("%1", "$a", "claude:/home/u/x"),
            "[CC]~/x",
            "/home/u/x",
        )]);
        // `agents` set the pane options: the session gets its mark only.
        assert_eq!(args(&cmds(&s)), ["set-option -t $a @kmux_home 1"]);
        s.panes[0].home = true;
        assert!(cmds(&s).is_empty());
    }

    #[test]
    fn a_shell_that_is_left_in_a_home_session_is_no_agent() {
        let mut shell = named(pane("%2", "$a", "@a"), "[CC]~/x", "/home/u/x");
        shell.home = true;
        assert!(cmds(&snap(vec![shell])).is_empty());
    }

    #[test]
    fn pane_files_follow_the_map() {
        let tmp = tempfile::tempdir().unwrap();
        let s = snap(vec![
            agent("%7", "$a", "claude:/a"),
            agent("%9", "$b", "pi:/b"),
        ]);
        write_pane_map(tmp.path(), &pane_map(&s)).unwrap();
        assert_eq!(
            agent_of_pane(tmp.path(), "%7").unwrap().as_str(),
            "claude:/a"
        );
        let s = snap(vec![agent("%9", "$b", "pi:/b")]);
        write_pane_map(tmp.path(), &pane_map(&s)).unwrap();
        assert!(agent_of_pane(tmp.path(), "%7").is_none());
        assert_eq!(agent_of_pane(tmp.path(), "%9").unwrap().as_str(), "pi:/b");
        assert!(agent_of_pane(tmp.path(), "../x").is_none());
    }
}
