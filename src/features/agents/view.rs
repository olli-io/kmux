//! tmux snapshot -> the list of agents (no status).

use crate::domain::{Agent, Location};
use crate::tmux::Snapshot;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Project and worktree of each directory. They come from the directory, so
/// this is a cache and not state.
#[derive(Default)]
pub struct Locations {
    cache: HashMap<PathBuf, Location>,
}

impl Locations {
    fn get(&mut self, dir: &Path) -> &Location {
        self.cache
            .entry(dir.to_path_buf())
            .or_insert_with(|| Location::of_canonical(dir))
    }
}

pub fn hostname() -> String {
    nix::unistd::gethostname()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One `Agent` for each agent id of the snapshot, sorted by id.
pub fn build(snap: &Snapshot, locations: &mut Locations, hostname: &str) -> Vec<Agent> {
    let mut seen = HashSet::new();
    let mut agents = Vec::new();
    for pane in snap.agents() {
        let (Some(id), Some((kind, dir))) = (&pane.agent, pane.kind_dir()) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let location = locations.get(&dir);
        // tmux sets the host name as the title of a new pane.
        let title = if pane.title == hostname {
            String::new()
        } else {
            pane.title.clone()
        };
        agents.push(Agent {
            id: id.clone(),
            kind,
            project: location.project.clone(),
            worktree: location.worktree.clone(),
            dir,
            pane: pane.id.clone(),
            title,
            status: None,
            status_ts: 0,
            seen: false,
            external_clients: snap.external_clients(snap.home_session(pane)),
            sandbox: pane.sandbox.clone(),
            git: None,
        });
    }
    agents.sort_by(|a, b| a.id.cmp(&b.id));
    agents
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::snapshot::fixture::*;

    #[test]
    fn builds_agents_with_clients_of_the_home_session() {
        let mut b = agent("%4", "$b", "pi:/srv/b");
        b.title = "fix login".to_string();
        // A is on view: its pane is in the UI window.
        let mut a = in_ui(agent("%3", "$a", "claude:/srv/a"));
        a.title = "host".to_string();
        let mut second = client("$b");
        second.name = "/dev/pts/second".to_string();
        let snap = Snapshot {
            panes: vec![sidebar("%1"), stand_in("%2", "$a"), a, b],
            clients: vec![client("$ui"), client("$a"), client("$b"), second],
            workmux_optout: vec![],
            slot_tty: None,
        };
        let agents = build(&snap, &mut Locations::default(), "host");
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0].id.as_str(), "claude:/srv/a");
        assert_eq!(agents[0].project, "a");
        assert_eq!(agents[0].title, "");
        // The clients of the home session, not those of the UI session.
        assert_eq!(agents[0].external_clients, 1);
        assert_eq!(agents[1].title, "fix login");
        assert_eq!(agents[1].external_clients, 2);
    }
}
