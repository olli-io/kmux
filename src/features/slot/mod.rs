//! The slot: show an agent, repair the UI window, the placeholder text.

pub mod apply;
pub mod placeholder;
pub mod plan;
pub mod terminal;

pub use apply::pass;
pub use plan::{Show, Want};

use crate::tmux::Snapshot;
use std::collections::HashSet;

/// The problems that the daemon does not repair (4.4). The sidebar shows them.
pub fn warnings(snap: &Snapshot) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(ui) = snap.ui() {
        if ui.others.len() > 1 {
            out.push(format!(
                "the UI window has {} extra panes",
                ui.others.len() - 1
            ));
        } else if let Some(slot) = ui.slot()
            && !slot.is_slot()
            && !slot.is_agent()
        {
            out.push("an unknown pane is in the slot".to_string());
        }
    }

    let mut ids = HashSet::new();
    for pane in &snap.panes {
        if pane.is_agent()
            && let Some(id) = &pane.agent
            && !ids.insert(id)
        {
            out.push(format!("two panes have the agent {id}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::snapshot::fixture::*;

    #[test]
    fn warns_for_an_unknown_pane_in_the_slot() {
        let snap = Snapshot {
            panes: vec![sidebar("%1"), in_ui(pane("%2", "$ui", "@ui"))],
            clients: vec![],
            workmux_optout: vec![],
            slot_tty: None,
        };
        assert_eq!(warnings(&snap), ["an unknown pane is in the slot"]);
    }

    #[test]
    fn no_warning_for_a_good_state() {
        let snap = Snapshot {
            // A home session belongs to the user: a second pane is permitted.
            panes: vec![
                sidebar("%1"),
                in_ui(agent("%3", "$a", "claude:/a")),
                stand_in("%2", "$a"),
                pane("%4", "$a", "@$a"),
            ],
            clients: vec![],
            workmux_optout: vec![],
            slot_tty: None,
        };
        assert!(warnings(&snap).is_empty());
    }
}
