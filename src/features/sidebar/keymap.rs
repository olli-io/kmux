//! Keys of the sidebar (8.2).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    First,
    Last,
    /// Show the agent and make the slot the active pane.
    Show,
    New,
    Stop,
    Restart,
    Help,
}

/// The keys of the key list. The keys that move the cursor are not in it.
pub const HELP: [(&str, &str); 4] = [
    ("l", "Focus"),
    ("a", "Agent picker"),
    ("r", "Restart agent"),
    ("x", "Kill agent"),
];

pub fn action(key: KeyEvent) -> Option<Action> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return None;
    }
    Some(match key.code {
        KeyCode::Char('j') | KeyCode::Down => Action::Down,
        KeyCode::Char('k') | KeyCode::Up => Action::Up,
        KeyCode::Home => Action::First,
        KeyCode::End => Action::Last,
        KeyCode::Enter | KeyCode::Char('l') => Action::Show,
        KeyCode::Char('a') => Action::New,
        KeyCode::Char('x') => Action::Stop,
        KeyCode::Char('r') => Action::Restart,
        KeyCode::Char('?') => Action::Help,
        _ => return None,
    })
}
