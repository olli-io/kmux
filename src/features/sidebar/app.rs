//! The state of the sidebar. No input or output here.

use super::keymap::{Action, action};
use crate::config::{Align, Key};
use crate::domain::{Agent, AgentId, Status, sort_agents};
use crate::proto::{Request, SnapshotMsg};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The order does not change while the cursor moved in this time.
pub const FREEZE: Duration = Duration::from_secs(2);
/// Lines from the top of one tile to the top of the next.
pub const TILE_PITCH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Help,
    /// Ask before the agent is stopped.
    ConfirmStop(AgentId),
    /// Ask before the agent is started again.
    ConfirmRestart(AgentId),
}

pub struct App {
    /// `None`: no connection to the daemon.
    pub snapshot: Option<SnapshotMsg>,
    /// The agent ids in the order of the tiles.
    order: Vec<AgentId>,
    pub cursor: usize,
    /// The index of the first tile on the screen.
    pub offset: usize,
    /// The row of the first tile on the screen.
    pub top: u16,
    /// The number of tiles that the screen has room for.
    pub visible: usize,
    last_move: Option<Instant>,
    focused: bool,
    pub mode: Mode,
    /// The last error of a request.
    pub message: Option<String>,
    pub align: Align,
    /// The keys of the config (`sidebar.keys`).
    pub keys: BTreeMap<char, Key>,
    /// The agent that got a status while it was on view: its id, the time
    /// of the status, and when the sidebar got it.
    status_on_view: Option<(AgentId, u64, Instant)>,
}

/// The time that the icon of a `done` agent hops.
const DONE_HOP_SECS: u64 = 10;

/// The icon of the agent hops: the agent is `waiting`, or `done` for less
/// than `DONE_HOP_SECS`. It does not hop when the user saw the agent.
/// `now`: the unix time.
pub fn hops(agent: &Agent, now: u64) -> bool {
    !agent.seen
        && match agent.status {
            Some(Status::Waiting) => true,
            Some(Status::Done) => now.saturating_sub(agent.status_ts) < DONE_HOP_SECS,
            _ => false,
        }
}

impl Default for App {
    fn default() -> Self {
        App {
            snapshot: None,
            order: Vec::new(),
            cursor: 0,
            offset: 0,
            top: 0,
            visible: 0,
            last_move: None,
            focused: true,
            mode: Mode::Normal,
            message: None,
            align: Align::default(),
            keys: BTreeMap::new(),
            status_on_view: None,
        }
    }
}

impl App {
    /// The agents in the order of the tiles.
    pub fn agents(&self) -> Vec<&Agent> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        self.order
            .iter()
            .filter_map(|id| snapshot.agents.iter().find(|a| &a.id == id))
            .collect()
    }

    pub fn selected(&self) -> Option<&Agent> {
        self.agents().get(self.cursor).copied()
    }

    pub fn on_view(&self) -> Option<&AgentId> {
        self.snapshot.as_ref()?.on_view.as_ref()
    }

    fn status_ts(&self, id: &AgentId) -> Option<u64> {
        let agents = &self.snapshot.as_ref()?.agents;
        Some(agents.iter().find(|a| &a.id == id)?.status_ts)
    }

    /// The agent got its status while it was on view, and is on view since
    /// then: when the sidebar got the status.
    pub fn status_on_view(&self, agent: &Agent) -> Option<Instant> {
        self.status_on_view
            .as_ref()
            .filter(|(id, ts, _)| *id == agent.id && *ts == agent.status_ts)
            .map(|(.., at)| *at)
    }

    /// The time when the order can change again.
    pub fn frozen_until(&self, now: Instant) -> Option<Instant> {
        self.last_move.map(|t| t + FREEZE).filter(|t| *t > now)
    }

    pub fn set_snapshot(&mut self, snapshot: Option<SnapshotMsg>, now: Instant) {
        let old_on_view = self.on_view().cloned();
        let old_ts = old_on_view.as_ref().and_then(|id| self.status_ts(id));
        self.snapshot = snapshot;
        if self.on_view() != old_on_view.as_ref() {
            self.status_on_view = None;
        } else if let Some(id) = &old_on_view
            && let Some(ts) = self.status_ts(id)
            && Some(ts) != old_ts
        {
            self.status_on_view = Some((id.clone(), ts, now));
        }
        if let Mode::ConfirmStop(id) | Mode::ConfirmRestart(id) = &self.mode
            && !self.order_source().iter().any(|a| &a.id == id)
        {
            self.mode = Mode::Normal;
        }
        self.reorder(now);
        // `Enter` moves the focus before the snapshot with the new agent arrives.
        if !self.focused && self.on_view() != old_on_view.as_ref() {
            self.cursor_to_on_view();
        }
    }

    fn order_source(&self) -> &[Agent] {
        self.snapshot.as_ref().map_or(&[], |s| &s.agents)
    }

    /// Compute the order again. The cursor stays on its agent.
    pub fn reorder(&mut self, now: Instant) {
        // Keep the order while the daemon restarts, else the cursor is lost.
        if self.snapshot.is_none() {
            return;
        }
        let selected = self.order.get(self.cursor).cloned();
        let mut sorted = self.order_source().to_vec();
        sort_agents(&mut sorted);
        let sorted: Vec<AgentId> = sorted.into_iter().map(|a| a.id).collect();
        if self.frozen_until(now).is_some() {
            // Keep the order. Remove agents that are gone, add new agents at the end.
            self.order.retain(|id| sorted.contains(id));
            for id in sorted {
                if !self.order.contains(&id) {
                    self.order.push(id);
                }
            }
        } else {
            self.order = sorted;
        }
        self.cursor = selected
            .and_then(|id| self.order.iter().position(|o| *o == id))
            .unwrap_or(self.cursor)
            .min(self.order.len().saturating_sub(1));
    }

    fn move_to(&mut self, index: usize, now: Instant) {
        self.cursor = index.min(self.order.len().saturating_sub(1));
        self.last_move = Some(now);
    }

    /// The sidebar got or lost the focus: the cursor goes to the agent on
    /// view, which is the agent that the user comes from or goes to.
    pub fn focus_changed(&mut self, focused: bool) {
        self.focused = focused;
        self.cursor_to_on_view();
    }

    fn cursor_to_on_view(&mut self) {
        if self.mode != Mode::Normal {
            return;
        }
        let on_view = self.on_view();
        if let Some(index) = on_view.and_then(|id| self.order.iter().position(|o| o == id)) {
            self.cursor = index;
        }
    }

    fn show_selected(&self) -> Option<Request> {
        self.selected().map(|agent| Request::Show {
            agent: Some(agent.id.clone()),
            next: false,
            prev: false,
            focus: true,
        })
    }

    /// The command of a configured key, and the directory and the pane id
    /// of the selected agent. A configured key replaces the built-in key.
    pub fn command(&self, key: KeyEvent) -> Option<(String, PathBuf, String)> {
        let KeyCode::Char(c) = key.code else {
            return None;
        };
        if self.mode != Mode::Normal || key.modifiers.contains(KeyModifiers::CONTROL) {
            return None;
        }
        let key = self.keys.get(&c)?;
        let agent = self.selected()?;
        Some((key.command.clone(), agent.dir.clone(), agent.pane.clone()))
    }

    /// Handle a key. Returns a request for the daemon.
    pub fn key(&mut self, key: KeyEvent, now: Instant) -> Option<Request> {
        self.message = None;
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Help => return None,
            Mode::ConfirmStop(agent) => {
                return matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y'))
                    .then_some(Request::Kill { agent });
            }
            Mode::ConfirmRestart(agent) => {
                return matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y'))
                    .then_some(Request::Restart { agent });
            }
            Mode::Normal => {}
        }
        // `command` gives nothing when no agent is selected.
        if matches!(key.code, KeyCode::Char(c) if self.keys.contains_key(&c)) {
            return None;
        }
        match action(key)? {
            Action::Down => self.move_to(self.cursor + 1, now),
            Action::Up => self.move_to(self.cursor.saturating_sub(1), now),
            Action::First => self.move_to(0, now),
            Action::Last => self.move_to(usize::MAX, now),
            Action::Show => return self.show_selected(),
            Action::New => return Some(Request::Picker { close: false }),
            Action::Stop => {
                // Only an agent that works or waits can lose work: ask
                // for that one. An agent that is done stops at once.
                let agent = self.selected()?;
                let id = agent.id.clone();
                if matches!(agent.status, Some(Status::Working | Status::Waiting)) {
                    self.mode = Mode::ConfirmStop(id);
                } else {
                    return Some(Request::Kill { agent: id });
                }
            }
            Action::Restart => {
                // The same rule as for `Stop`.
                let agent = self.selected()?;
                let id = agent.id.clone();
                if matches!(agent.status, Some(Status::Working | Status::Waiting)) {
                    self.mode = Mode::ConfirmRestart(id);
                } else {
                    return Some(Request::Restart { agent: id });
                }
            }
            Action::Help => self.mode = Mode::Help,
        }
        None
    }

    /// A mouse click on a row of the list. The same as `Enter` on that tile.
    pub fn click(&mut self, row: u16, now: Instant) -> Option<Request> {
        if self.mode != Mode::Normal {
            return None;
        }
        let row = row.checked_sub(self.top)? as usize;
        if row % TILE_PITCH == TILE_PITCH - 1 {
            return None;
        }
        let tile = row / TILE_PITCH;
        let index = self.offset + tile;
        if tile >= self.visible || index >= self.order.len() {
            return None;
        }
        self.move_to(index, now);
        self.show_selected()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::domain::Kind;

    pub fn agent(name: &str, status: Option<Status>, ts: u64) -> Agent {
        Agent {
            id: AgentId::parse(&format!("claude:/git/{name}")).unwrap(),
            kind: Kind::Claude,
            dir: format!("/git/{name}").into(),
            project: name.to_string(),
            worktree: None,
            pane: "%1".to_string(),
            title: String::new(),
            status,
            status_ts: ts,
            seen: false,
            external_clients: 0,
            sandbox: None,
            git: None,
        }
    }

    pub fn snapshot(agents: Vec<Agent>) -> SnapshotMsg {
        SnapshotMsg {
            rev: 1,
            agents,
            ..Default::default()
        }
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn names(app: &App) -> Vec<String> {
        app.agents().iter().map(|a| a.project.clone()).collect()
    }

    #[test]
    fn order_is_by_group_and_the_cursor_follows_its_agent() {
        let now = Instant::now();
        let mut app = App::default();
        app.set_snapshot(
            Some(snapshot(vec![
                agent("a", Some(Status::Working), 1),
                agent("b", None, 0),
            ])),
            now,
        );
        assert_eq!(names(&app), ["a", "b"]);
        app.cursor = 1;
        app.set_snapshot(
            Some(snapshot(vec![
                agent("a", Some(Status::Working), 1),
                agent("b", Some(Status::Waiting), 5),
            ])),
            now,
        );
        assert_eq!(names(&app), ["b", "a"]);
        assert_eq!(app.selected().unwrap().project, "b");
    }

    #[test]
    fn order_is_frozen_for_two_seconds_after_a_move() {
        let start = Instant::now();
        let mut app = App::default();
        app.set_snapshot(
            Some(snapshot(vec![
                agent("a", Some(Status::Working), 1),
                agent("b", None, 0),
            ])),
            start,
        );
        app.key(key('j'), start);
        let changed = snapshot(vec![
            agent("a", Some(Status::Working), 1),
            agent("b", Some(Status::Waiting), 5),
            agent("c", Some(Status::Waiting), 9),
        ]);
        app.set_snapshot(Some(changed), start + Duration::from_millis(500));
        assert_eq!(
            names(&app),
            ["a", "b", "c"],
            "frozen: new agents at the end"
        );
        assert!(app.frozen_until(start + Duration::from_secs(1)).is_some());
        let later = start + Duration::from_secs(3);
        assert!(app.frozen_until(later).is_none());
        app.reorder(later);
        assert_eq!(names(&app), ["c", "b", "a"]);
        assert_eq!(app.selected().unwrap().project, "b");
    }

    #[test]
    fn the_cursor_stays_when_the_daemon_restarts() {
        let now = Instant::now();
        let snap = snapshot(vec![agent("a", None, 0), agent("b", None, 0)]);
        let mut app = App::default();
        app.set_snapshot(Some(snap.clone()), now);
        app.cursor = 1;
        app.set_snapshot(None, now);
        app.reorder(now);
        assert!(app.selected().is_none());
        app.set_snapshot(Some(snap), now);
        assert_eq!(app.selected().unwrap().project, "b");
    }

    #[test]
    fn keys_make_requests() {
        let now = Instant::now();
        let mut app = App::default();
        app.set_snapshot(
            Some(snapshot(vec![agent("a", None, 0), agent("b", None, 0)])),
            now,
        );
        app.key(key('G'), now);
        assert_eq!(app.cursor, 0, "`G` is no key");
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), now);
        assert_eq!(app.cursor, 1);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            app.key(enter, now),
            Some(Request::Show {
                agent: Some(AgentId::parse("claude:/git/b").unwrap()),
                next: false,
                prev: false,
                focus: true
            })
        );
        assert_eq!(app.key(key(' '), now), None, "`Space` is no key");
        assert!(matches!(
            app.key(key('l'), now),
            Some(Request::Show { focus: true, .. })
        ));
        assert_eq!(
            app.key(key('a'), now),
            Some(Request::Picker { close: false })
        );
        assert_eq!(app.key(key('q'), now), None, "`q` is no key");
    }

    #[test]
    fn stop_asks_first() {
        let now = Instant::now();
        let mut app = App::default();
        app.set_snapshot(
            Some(snapshot(vec![agent("a", Some(Status::Working), 0)])),
            now,
        );
        assert_eq!(app.key(key('x'), now), None);
        assert!(matches!(app.mode, Mode::ConfirmStop(_)));
        assert_eq!(app.key(key('n'), now), None);
        assert_eq!(app.mode, Mode::Normal);
        app.key(key('x'), now);
        assert_eq!(
            app.key(key('y'), now),
            Some(Request::Kill {
                agent: AgentId::parse("claude:/git/a").unwrap()
            })
        );
    }

    #[test]
    fn stop_does_not_ask_for_an_agent_that_is_done() {
        let now = Instant::now();
        for status in [Some(Status::Done), None] {
            let mut app = App::default();
            app.set_snapshot(Some(snapshot(vec![agent("a", status, 0)])), now);
            assert_eq!(
                app.key(key('x'), now),
                Some(Request::Kill {
                    agent: AgentId::parse("claude:/git/a").unwrap()
                })
            );
            assert_eq!(app.mode, Mode::Normal);
        }
        let mut app = App::default();
        app.set_snapshot(
            Some(snapshot(vec![agent("a", Some(Status::Waiting), 0)])),
            now,
        );
        assert_eq!(app.key(key('x'), now), None);
        assert!(matches!(app.mode, Mode::ConfirmStop(_)));
    }

    #[test]
    fn restart_asks_first_only_for_an_agent_that_works_or_waits() {
        let now = Instant::now();
        let restart = Some(Request::Restart {
            agent: AgentId::parse("claude:/git/a").unwrap(),
        });
        let mut app = App::default();
        app.set_snapshot(Some(snapshot(vec![agent("a", Some(Status::Done), 0)])), now);
        assert_eq!(app.key(key('r'), now), restart);
        app.set_snapshot(
            Some(snapshot(vec![agent("a", Some(Status::Working), 0)])),
            now,
        );
        assert_eq!(app.key(key('r'), now), None);
        assert!(matches!(app.mode, Mode::ConfirmRestart(_)));
        assert_eq!(app.key(key('n'), now), None);
        assert_eq!(app.mode, Mode::Normal);
        app.key(key('r'), now);
        assert_eq!(app.key(key('y'), now), restart);
    }

    #[test]
    fn a_click_on_a_tile_is_enter() {
        let now = Instant::now();
        let mut app = App::default();
        app.set_snapshot(
            Some(snapshot(vec![agent("a", None, 0), agent("b", None, 0)])),
            now,
        );
        app.visible = 2;
        assert!(app.click(3, now).is_none(), "the line between two tiles");
        assert!(app.click(9, now).is_none(), "below the last tile");
        let request = app.click(4, now);
        assert_eq!(app.cursor, 1);
        assert!(matches!(request, Some(Request::Show { focus: true, .. })));
    }

    #[test]
    fn a_click_below_the_visible_tiles_does_nothing() {
        let now = Instant::now();
        let mut app = App::default();
        let agents = ["a", "b", "c"].map(|name| agent(name, None, 0)).to_vec();
        app.set_snapshot(Some(snapshot(agents)), now);
        app.visible = 1;
        assert_eq!(app.click(4, now), None);
        assert_eq!(app.cursor, 0);
    }

    #[test]
    fn the_cursor_follows_the_agent_on_view_with_no_focus() {
        let now = Instant::now();
        let on_view = |name: &str| {
            let mut snap = snapshot(vec![agent("a", None, 0), agent("b", None, 0)]);
            snap.on_view = Some(
                snap.agents
                    .iter()
                    .find(|a| a.project == name)
                    .unwrap()
                    .id
                    .clone(),
            );
            Some(snap)
        };
        let mut app = App::default();
        app.set_snapshot(on_view("a"), now);
        app.key(key('j'), now);
        app.set_snapshot(on_view("a"), now);
        assert_eq!(app.cursor, 1, "the user moves the cursor");
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), now);
        app.focus_changed(false);
        app.set_snapshot(on_view("b"), now);
        assert_eq!(app.selected().unwrap().project, "b");
    }

    #[test]
    fn a_configured_key_gives_its_command_for_the_selected_agent() {
        let mut app = App::default();
        app.keys.insert(
            'g',
            Key {
                command: "lazygit".to_string(),
                label: Some("git".to_string()),
            },
        );
        let g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE);
        assert_eq!(app.command(g), None, "no agent");
        let a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        app.keys.insert('a', app.keys[&'g'].clone());
        assert_eq!(app.key(a, Instant::now()), None, "not the built-in action");
        app.set_snapshot(Some(snapshot(vec![agent("a", None, 0)])), Instant::now());
        assert_eq!(
            app.command(g),
            Some((
                "lazygit".to_string(),
                PathBuf::from("/git/a"),
                "%1".to_string()
            ))
        );
        let e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE);
        assert_eq!(app.command(e), None, "not in the config");
        let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert_eq!(app.command(ctrl_g), None);
        app.mode = Mode::Help;
        assert_eq!(app.command(g), None);
    }
}
