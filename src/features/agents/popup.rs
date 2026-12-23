//! The picker: in the slot, and `kmux pick`. One list with the agents and
//! the projects that have no agent, and a filter.

use super::{list, start, worktree};
use crate::config::Config;
use crate::domain::{Agent, AgentId, Kind, Status, now_secs, sort_agents, tilde};
use crate::proto::{self, Request};
use crate::tmux::RealTmux;
use anyhow::Result;
use crossterm::{
    event::{
        self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    style::Print,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, List, ListItem, ListState, Paragraph},
};
use std::path::{Path, PathBuf};

/// The directories of the picker: `~`, `~/.config`, then the projects. They
/// are canonical, as the directory of an agent is.
pub fn picker_dirs(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = Vec::new();
    if let Some(home) = home::home_dir() {
        all.push(home.join(".config"));
        all.insert(0, home);
    }
    all.extend(project_dirs(roots));
    let mut dirs = Vec::new();
    for dir in all {
        let dir = dir.canonicalize().unwrap_or(dir);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// The directories below the project roots, sorted.
pub fn project_dirs(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
            })
            .collect();
        found.sort();
        dirs.extend(found);
    }
    dirs
}

/// The text that the filter reads for a directory: the path, and the path
/// with `~`.
fn dir_text(dir: &Path) -> String {
    format!("{} {}", dir.display(), tilde(dir)).to_lowercase()
}

/// A query that is a path of a directory (`/x` or `~/x`).
fn typed_dir(query: &str) -> Option<PathBuf> {
    let path = if let Some(rest) = query.strip_prefix("~/") {
        home::home_dir()?.join(rest)
    } else if query.starts_with('/') {
        PathBuf::from(query)
    } else {
        return None;
    };
    path.canonicalize().ok().filter(|path| path.is_dir())
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Agent(Box<Agent>),
    /// A directory that has no agent.
    Project(PathBuf),
}

impl Row {
    fn dir(&self) -> &PathBuf {
        match self {
            Row::Agent(agent) => &agent.dir,
            Row::Project(dir) => dir,
        }
    }
}

enum Stage {
    List,
    /// The kind of the new agent in this directory, and the cursor of the
    /// kinds. The cursor of the list does not change.
    Kind(PathBuf, usize),
    /// The name of the new worktree in the project of this directory.
    Worktree(PathBuf, String),
    Error(String),
}

struct Picker {
    agents: Vec<Agent>,
    dirs: Vec<PathBuf>,
    query: String,
    cursor: usize,
    stage: Stage,
    /// Draw a box with a border at the center of the terminal, and the
    /// BACKDROP color outside it: the picker in the slot.
    border: bool,
    /// With it, do not wait for the daemon to show an agent: this terminal is
    /// the slot, and the daemon waits for it to attach a client.
    on_error: Option<OnError>,
}

/// Gets the error of a request that the picker did not wait for.
pub type OnError = Box<dyn FnOnce(String) + Send>;

/// What the picker gets from its terminal.
pub enum Input {
    Key(KeyEvent),
    /// Draw again: the terminal has a new size.
    Redraw,
    /// Stop the picker.
    Close,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Continue,
    Cancel,
    Show(AgentId),
    /// `sandbox`: with the sandbox command. `show`: put the agent in the
    /// slot and close the picker.
    Start {
        kind: Kind,
        dir: PathBuf,
        sandbox: bool,
        show: bool,
    },
    Kill(AgentId),
    Worktree(PathBuf, String),
}

/// The text that the filter reads for an agent.
fn agent_text(agent: &Agent) -> String {
    format!(
        "{} {} {} {}",
        agent.label(),
        agent.kind,
        agent.title,
        dir_text(&agent.dir)
    )
    .to_lowercase()
}

impl Picker {
    fn new(agents: Vec<Agent>, dirs: Vec<PathBuf>) -> Self {
        Picker {
            agents,
            dirs,
            query: String::new(),
            cursor: 0,
            stage: Stage::List,
            border: false,
            on_error: None,
        }
    }

    /// One row for each directory, in the order of the directories: its
    /// agents, or the project if it has no agent. The agents of other
    /// directories are first.
    fn rows(&self) -> Vec<Row> {
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let hit = |text: String| words.iter().all(|w| text.contains(w));
        let typed = typed_dir(&self.query);
        let is_typed = |dir: &PathBuf| typed.as_ref() == Some(dir);
        let agent_row = |agent: &Agent| Row::Agent(Box::new(agent.clone()));
        let mut rows: Vec<Row> = self
            .agents
            .iter()
            .filter(|agent| !self.dirs.contains(&agent.dir))
            .filter(|agent| is_typed(&agent.dir) || hit(agent_text(agent)))
            .map(agent_row)
            .collect();
        if let Some(dir) = &typed
            && !self.dirs.contains(dir)
            && !self.agents.iter().any(|agent| agent.dir == *dir)
        {
            rows.push(Row::Project(dir.clone()));
        }
        for dir in &self.dirs {
            let mut here = self.agents.iter().filter(|a| a.dir == *dir).peekable();
            if here.peek().is_none() {
                if is_typed(dir) || hit(dir_text(dir)) {
                    rows.push(Row::Project(dir.clone()));
                }
                continue;
            }
            rows.extend(
                here.filter(|agent| is_typed(dir) || hit(agent_text(agent)))
                    .map(agent_row),
            );
        }
        rows
    }

    fn row(&self) -> Option<Row> {
        self.rows().into_iter().nth(self.cursor)
    }

    fn len(&self) -> usize {
        match self.stage {
            Stage::List => self.rows().len(),
            Stage::Kind(..) => Kind::ALL.len(),
            Stage::Worktree(..) | Stage::Error(_) => 0,
        }
    }

    fn step(&mut self, down: bool) {
        let last = self.len().saturating_sub(1);
        let cursor = match &mut self.stage {
            Stage::Kind(_, cursor) => cursor,
            _ => &mut self.cursor,
        };
        *cursor = if down {
            (*cursor + 1).min(last)
        } else {
            cursor.saturating_sub(1)
        };
    }

    /// The agents after a start or a kill.
    fn reload(&mut self, agents: Vec<Agent>) {
        self.agents = agents;
        self.cursor = self.cursor.min(self.len().saturating_sub(1));
    }

    fn start(kind: Kind, dir: &Path, sandbox: bool, show: bool) -> Outcome {
        Outcome::Start {
            kind,
            dir: dir.to_path_buf(),
            sandbox,
            show,
        }
    }

    fn key(&mut self, key: KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // A terminal in a tmux popup can give no Shift+Enter: Ctrl+b is the
        // same key.
        let bare = match key.code {
            KeyCode::Enter => key.modifiers.contains(KeyModifiers::SHIFT),
            KeyCode::Char('b') => ctrl,
            _ => false,
        };
        let enter = key.code == KeyCode::Enter || bare;
        match (&mut self.stage, key.code) {
            (Stage::Error(_), _) => self.stage = Stage::List,
            (_, KeyCode::Esc) => return Outcome::Cancel,
            (_, KeyCode::Char('c')) if ctrl => return Outcome::Cancel,
            (Stage::List | Stage::Kind(..), KeyCode::Down) => self.step(true),
            (Stage::List | Stage::Kind(..), KeyCode::Up) => self.step(false),
            (Stage::List | Stage::Kind(..), KeyCode::Char('j')) if ctrl => self.step(true),
            (Stage::List | Stage::Kind(..), KeyCode::Char('k' | 'p')) if ctrl => self.step(false),

            (Stage::List, _) if enter => match self.row() {
                Some(Row::Agent(agent)) if !bare => return Outcome::Show(agent.id.clone()),
                Some(row) => return Self::start(Kind::ALL[0], row.dir(), !bare, true),
                None => {}
            },
            (Stage::List, KeyCode::Tab) => {
                if let Some(row) = self.row() {
                    self.stage = Stage::Kind(row.dir().clone(), 0);
                }
            }
            (Stage::List, KeyCode::Char('o')) if ctrl => {
                if let Some(Row::Project(dir)) = self.row() {
                    return Self::start(Kind::ALL[0], &dir, true, false);
                }
            }
            (Stage::List, KeyCode::Char('n')) if ctrl => {
                if let Some(row) = self.row() {
                    self.stage = Stage::Worktree(row.dir().clone(), String::new());
                }
            }
            (Stage::List, KeyCode::Char('x')) if ctrl => {
                if let Some(Row::Agent(agent)) = self.row() {
                    return Outcome::Kill(agent.id.clone());
                }
            }
            (Stage::List, KeyCode::Backspace) => {
                self.query.pop();
                self.cursor = 0;
            }
            (Stage::List, KeyCode::Char(c)) if !ctrl => {
                self.query.push(c);
                self.cursor = 0;
            }

            (Stage::Kind(..), KeyCode::Char('j')) => self.step(true),
            (Stage::Kind(..), KeyCode::Char('k')) => self.step(false),
            (Stage::Kind(dir, cursor), _) if enter => {
                return Self::start(Kind::ALL[*cursor], dir, !bare, true);
            }
            (Stage::Kind(dir, _), KeyCode::Char(c @ '1'..='3')) => {
                return Self::start(Kind::ALL[c as usize - '1' as usize], dir, true, true);
            }
            (Stage::Kind(..), KeyCode::Backspace) => self.stage = Stage::List,

            (Stage::Worktree(dir, name), KeyCode::Enter) => {
                if !name.is_empty() {
                    return Outcome::Worktree(dir.clone(), name.clone());
                }
            }
            (Stage::Worktree(_, name), KeyCode::Backspace) => {
                if name.pop().is_none() {
                    self.stage = Stage::List;
                }
            }
            (Stage::Worktree(_, name), KeyCode::Char(c)) if !ctrl && !c.is_whitespace() => {
                name.push(c);
            }
            _ => {}
        }
        Outcome::Continue
    }

    fn draw(&self, f: &mut Frame, now: u64) {
        let mut area = f.area();
        if self.border {
            let full = area;
            area = centered(area);
            let buffer = f.buffer_mut();
            buffer.set_style(full, Style::default().bg(BACKDROP));
            buffer.set_style(area, Style::default().bg(Color::Reset));
            let block = Block::bordered()
                .border_style(Style::default().fg(BORDER))
                .title(" agents ");
            let inner = block.inner(area);
            f.render_widget(block, area);
            area = inner;
        }
        let [head, rule_top, body, rule_bottom, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        // The text that has no color of its own.
        f.buffer_mut().set_style(area, Style::default().fg(TEXT));
        let dim = Style::default().fg(DIM);
        let input = |keys: &[(&str, &str)], label: &str, text: &str| {
            let mut spans = key_spans(keys);
            spans.push(Span::raw(format!("{label}: {text}")));
            spans.push(Span::styled("▏", dim));
            Line::from(spans)
        };
        let footer = |keys: &[(&str, &str)]| {
            let mut spans = vec![Span::styled("keybinds (CTRL +)", dim), separator()];
            spans.extend(key_spans(keys));
            spans.pop();
            Line::from(spans)
        };
        let (title, items, hint): (Line, Vec<Line>, Line) = match &self.stage {
            Stage::List => {
                let rows = self.rows();
                (
                    input(
                        &[
                            ("enter", "show"),
                            ("shift-enter", "bare"),
                            ("tab", "pick agent"),
                        ],
                        "filter",
                        &self.query,
                    ),
                    rows.iter().map(|row| row_line(row, now)).collect(),
                    footer(&[
                        ("o", "start in background"),
                        ("n", "new worktree"),
                        ("x", "kill"),
                        ("b", "bare"),
                    ]),
                )
            }
            Stage::Kind(dir, _) => (
                input(
                    &[
                        ("enter", "start"),
                        ("shift-enter", "bare"),
                        ("backspace", "back"),
                    ],
                    "agent",
                    "",
                ),
                Kind::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, k)| Line::raw(format!("{} {k}", i + 1)))
                    .collect(),
                Line::styled(format!("agent for {}", tilde(dir)), dim),
            ),
            Stage::Worktree(dir, name) => (
                input(&[("enter", "make and start")], "new worktree", name),
                vec![],
                Line::styled(format!("in the project of {}", tilde(dir)), dim),
            ),
            Stage::Error(message) => (
                Line::styled("error", Style::default().fg(DANGER)),
                vec![Line::raw(message.clone())],
                Line::styled("press a key", dim),
            ),
        };
        let width = area.width as usize;
        let rule = || Paragraph::new(Line::styled("─".repeat(width), Style::default().fg(BORDER)));
        // The prompt and the footer start below the pointer column.
        let indent = |area: Rect| {
            let [_, rest] =
                Layout::horizontal([Constraint::Length(2), Constraint::Min(0)]).areas(area);
            rest
        };
        f.render_widget(Paragraph::new(title), indent(head));
        f.render_widget(rule(), rule_top);
        let list = List::new(items.into_iter().map(ListItem::new))
            .highlight_symbol(Line::styled("▌ ", Style::default().fg(DANGER)))
            .highlight_style(
                Style::default()
                    .bg(SELECTED_BG)
                    .add_modifier(Modifier::BOLD),
            );
        let mut state = ListState::default();
        state.select(match self.stage {
            Stage::List => Some(self.cursor),
            Stage::Kind(_, cursor) => Some(cursor),
            Stage::Worktree(..) | Stage::Error(_) => None,
        });
        f.render_stateful_widget(list, body, &mut state);
        f.render_widget(rule(), rule_bottom);
        f.render_widget(Paragraph::new(hint), indent(foot));
    }
}

/// The box of the picker in the slot: 70 % of the area, at its center.
fn centered(area: Rect) -> Rect {
    let width = area.width * 7 / 10;
    let height = area.height * 7 / 10;
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

// Colors: gruvbox material, as the sidebar. BORDER is the
// `pane-border-style` color of tmux.conf.
const BORDER: Color = Color::Rgb(0x50, 0x49, 0x45);
const BACKDROP: Color = Color::Rgb(0x14, 0x16, 0x17);

const TEXT: Color = Color::Rgb(212, 190, 152); // fg0
const DIM: Color = Color::Rgb(146, 131, 116);
const KEY: Color = Color::Rgb(0xd8, 0xa6, 0x57);
const SELECTED_BG: Color = Color::Rgb(0x28, 0x28, 0x28);
const DANGER: Color = Color::Rgb(0xea, 0x69, 0x62);

fn separator() -> Span<'static> {
    Span::styled(" | ", Style::default().fg(BORDER))
}

/// `key -> label | ` for each key: the key in bold yellow.
fn key_spans(keys: &[(&str, &str)]) -> Vec<Span<'static>> {
    let key_style = Style::default().fg(KEY).add_modifier(Modifier::BOLD);
    keys.iter()
        .flat_map(|(key, label)| {
            [
                Span::styled(key.to_string(), key_style),
                Span::raw(format!(" -> {label}")),
                separator(),
            ]
        })
        .collect()
}

/// The time since the last status change: `5s`, `5m`, `5h`, `5d`.
fn age(status_ts: u64, now: u64) -> String {
    if status_ts == 0 {
        return String::new();
    }
    match now.saturating_sub(status_ts) {
        s @ 0..60 => format!("{s}s"),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

/// The kind of an agent, with its sandbox.
fn kind_text(agent: &Agent) -> String {
    match &agent.sandbox {
        Some(sandbox) => format!("{} · {sandbox}", agent.kind),
        None => agent.kind.to_string(),
    }
}

/// The path first. An agent then has its age, kind and title.
fn row_line(row: &Row, now: u64) -> Line<'static> {
    let dim = Style::default().fg(DIM);
    match row {
        Row::Project(dir) => Line::from(vec![Span::styled("○ ", dim), Span::raw(tilde(dir))]),
        Row::Agent(agent) => {
            let color = match agent.status {
                Some(Status::Working) => Color::Rgb(0x7d, 0xae, 0xa3),
                Some(Status::Waiting) => DANGER,
                Some(Status::Done) => Color::Rgb(0xa9, 0xb6, 0x65),
                None => DIM,
            };
            let mut stats = vec![age(agent.status_ts, now), kind_text(agent)];
            stats.retain(|part| !part.is_empty());
            Line::from(vec![
                Span::styled("● ", Style::default().fg(color)),
                Span::raw(tilde(&agent.dir)),
                Span::styled(format!("  {}  ", stats.join("  ")), dim),
                Span::raw(agent.title.clone()),
            ])
        }
    }
}

fn next_input() -> Result<Input> {
    loop {
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => return Ok(Input::Key(key)),
            Event::Resize(..) => return Ok(Input::Redraw),
            _ => {}
        }
    }
}

/// Ask the daemon to show an agent and focus the slot. With `on_error`, do
/// not wait for the answer.
fn show(tmux: &RealTmux, agent: AgentId, on_error: Option<OnError>) -> Result<()> {
    let request = Request::Show {
        agent: Some(agent),
        next: false,
        prev: false,
        focus: true,
    };
    if let Some(on_error) = on_error {
        let socket = tmux.socket().to_path_buf();
        std::thread::spawn(move || {
            if let Err(e) = proto::call(&socket, &request) {
                on_error(format!("{e:#}"));
            }
        });
    } else {
        proto::call(tmux.socket(), &request)?;
    }
    Ok(())
}

/// The agents in the order of the sidebar.
fn agents(tmux: &RealTmux) -> Vec<Agent> {
    let mut agents = list(tmux).unwrap_or_default();
    sort_agents(&mut agents);
    agents
}

/// Do the work of one outcome. `Ok(true)`: the picker is complete.
fn act(tmux: &RealTmux, config: &Config, picker: &mut Picker, outcome: Outcome) -> Result<bool> {
    // "Sandboxed" is the default only if the config has a sandbox command.
    let sandboxed = |kind: Kind, sandbox: bool| sandbox && config.sandbox_command(kind).is_some();
    match outcome {
        Outcome::Continue | Outcome::Cancel => return Ok(false),
        Outcome::Show(id) => show(tmux, id, picker.on_error.take())?,
        Outcome::Start {
            kind,
            dir,
            sandbox,
            show: true,
        } => {
            let id = start(tmux, config, kind, Some(&dir), sandboxed(kind, sandbox))?;
            show(tmux, id, picker.on_error.take())?;
        }
        Outcome::Start {
            kind, dir, sandbox, ..
        } => {
            start(tmux, config, kind, Some(&dir), sandboxed(kind, sandbox))?;
            // The daemon adds the agent to its list in the next pass.
            let _ = proto::call(tmux.socket(), &Request::Notify);
            std::thread::sleep(std::time::Duration::from_millis(150));
            picker.reload(agents(tmux));
            return Ok(false);
        }
        Outcome::Kill(agent) => {
            proto::call(tmux.socket(), &Request::Kill { agent })?;
            picker.reload(agents(tmux));
            return Ok(false);
        }
        Outcome::Worktree(dir, name) => {
            let path = worktree::add(&dir, &name)?;
            let kind = Kind::ALL[0];
            let id = start(tmux, config, kind, Some(&path), sandboxed(kind, true))?;
            show(tmux, id, picker.on_error.take())?;
        }
    }
    Ok(true)
}

const EXTENDED_KEYS_ON: &str = "\x1b[>4;2m";
const EXTENDED_KEYS_OFF: &str = "\x1b[>4m";

/// Run the picker in this terminal. `Ok(true)`: the picker did an action
/// that shows an agent. `Ok(false)`: the user cancelled it.
pub fn run(tmux: &RealTmux, config: &Config) -> Result<bool> {
    run_with(tmux, config, false, None, next_input)
}

/// The picker with the input of the caller: for a program that reads the
/// terminal itself. `Input::Close` gives `Ok(false)`. `on_error`: do
/// not wait for the daemon to show the agent; it gets the error. `border`:
/// draw the box with the border, and the backdrop color outside it.
pub fn run_with(
    tmux: &RealTmux,
    config: &Config,
    border: bool,
    on_error: Option<OnError>,
    mut next: impl FnMut() -> Result<Input>,
) -> Result<bool> {
    let mut picker = Picker::new(agents(tmux), picker_dirs(&config.project_roots()));
    picker.border = border;
    picker.on_error = on_error;
    let mut terminal = ratatui::init();
    // Shift+Enter is a key of its own only with extended keys: modifyOtherKeys
    // for tmux (`extended-keys on`), the kitty protocol for a terminal.
    let _ = execute!(
        std::io::stdout(),
        Print(EXTENDED_KEYS_ON),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    let result = (|| -> Result<bool> {
        loop {
            terminal.draw(|f| picker.draw(f, now_secs()))?;
            let key = match next()? {
                Input::Key(key) => key,
                Input::Redraw => continue,
                Input::Close => return Ok(false),
            };
            let outcome = picker.key(key);
            if outcome == Outcome::Cancel {
                return Ok(false);
            }
            match act(tmux, config, &mut picker, outcome) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(e) => picker.stage = Stage::Error(format!("{e:#}")),
            }
        }
    })();
    let _ = execute!(
        std::io::stdout(),
        PopKeyboardEnhancementFlags,
        Print(EXTENDED_KEYS_OFF)
    );
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn agent(dir: &str) -> Agent {
        Agent {
            id: AgentId::parse(&format!("pi:{dir}")).unwrap(),
            kind: Kind::Pi,
            dir: PathBuf::from(dir),
            project: "app".to_string(),
            worktree: None,
            pane: "%1".to_string(),
            title: "fix login".to_string(),
            status: None,
            status_ts: 0,
            seen: false,
            external_clients: 0,
            sandbox: None,
            git: None,
        }
    }

    #[test]
    fn lists_directories_and_filters() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["app", "Website", ".hidden"] {
            std::fs::create_dir(tmp.path().join(name)).unwrap();
        }
        std::fs::write(tmp.path().join("file"), "").unwrap();
        let dirs = project_dirs(&[tmp.path().to_path_buf(), "/nonexistent".into()]);
        assert_eq!(dirs.len(), 2);
        assert!(dirs.iter().all(|d| d.starts_with(tmp.path())));
        let mut picker = Picker::new(vec![], dirs);
        assert_eq!(picker.rows().len(), 2);
        picker.query = "web".to_string();
        let rows = picker.rows();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].dir().ends_with("Website"));
    }

    #[test]
    fn home_and_its_config_are_the_first_directories() {
        let home = home::home_dir().unwrap();
        let config = home.join(".config");
        let canonical = |dir: &PathBuf| dir.canonicalize().unwrap_or(dir.clone());
        assert_eq!(picker_dirs(&[]), [canonical(&home), canonical(&config)]);
        assert_eq!(dir_text(&config).split(' ').next_back(), Some("~/.config"));
    }

    #[test]
    fn a_symlink_to_a_project_is_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().canonicalize().unwrap().join("app");
        std::fs::create_dir(&app).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&app, &link).unwrap();
        let dirs = picker_dirs(&[tmp.path().to_path_buf()]);
        assert_eq!(typed_dir(&link.display().to_string()), Some(app.clone()));
        assert_eq!(dirs[2..], [app]);
    }

    #[test]
    fn an_agent_is_in_the_row_of_its_project() {
        let dirs = vec![PathBuf::from("/g/app"), PathBuf::from("/g/web")];
        let picker = Picker::new(vec![agent("/g/web"), agent("/other")], dirs);
        let rows = picker.rows();
        assert_eq!(rows.len(), 3);
        // An agent of no project is first.
        assert!(matches!(&rows[0], Row::Agent(a) if a.dir.ends_with("other")));
        assert_eq!(rows[1], Row::Project(PathBuf::from("/g/app")));
        assert!(matches!(&rows[2], Row::Agent(a) if a.dir.ends_with("web")));
        // The path is first, then the kind and the title.
        let line = row_line(&rows[2], 0).to_string();
        assert_eq!(line, "● /g/web  pi  fix login");
        assert!(line.find("pi").unwrap() < line.find("fix login").unwrap());
    }

    #[test]
    fn plain_text_has_the_gruvbox_foreground() {
        let picker = Picker::new(vec![], vec![PathBuf::from("/g/web")]);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 8)).unwrap();
        terminal.draw(|f| picker.draw(f, 0)).unwrap();
        let buffer = terminal.backend().buffer();
        // Row 2 is the first row of the list: pointer, mark, then the path.
        assert_eq!(buffer[(4, 2)].symbol(), "/");
        assert_eq!(buffer[(4, 2)].fg, TEXT);
    }

    #[test]
    fn the_box_is_at_the_center() {
        let mut picker = Picker::new(vec![], vec![PathBuf::from("/g/web")]);
        picker.border = true;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| picker.draw(f, 0)).unwrap();
        let buffer = terminal.backend().buffer();
        // The box has 70 columns and 14 lines, at the center.
        assert_eq!(centered(Rect::new(0, 0, 100, 20)), Rect::new(15, 3, 70, 14));
        assert_eq!(buffer[(15, 3)].symbol(), "┌");
        assert_eq!(buffer[(15, 3)].fg, BORDER);
        assert_eq!(buffer[(84, 16)].symbol(), "┘");
        // The backdrop is outside the box only.
        assert_eq!(buffer[(0, 0)].bg, BACKDROP);
        assert_eq!(buffer[(16, 4)].bg, Color::Reset);
        // The list is in the box: pointer, mark, then the path.
        assert_eq!(buffer[(20, 6)].symbol(), "/");
    }

    #[test]
    fn the_directory_of_an_agent_is_no_project() {
        let dirs = vec![PathBuf::from("/g/app"), PathBuf::from("/g/web")];
        let mut picker = Picker::new(vec![agent("/g/app")], dirs);
        let rows = picker.rows();
        assert_eq!(rows.len(), 2);
        assert!(matches!(&rows[0], Row::Agent(a) if a.dir.ends_with("app")));
        assert_eq!(rows[1], Row::Project(PathBuf::from("/g/web")));
        // The filter reads the title of an agent.
        for c in "login".chars() {
            picker.key(key(KeyCode::Char(c)));
        }
        assert_eq!(picker.rows().len(), 1);
        assert_eq!(
            picker.key(key(KeyCode::Enter)),
            Outcome::Show(AgentId::parse("pi:/g/app").unwrap())
        );
        assert_eq!(
            picker.key(ctrl('x')),
            Outcome::Kill(AgentId::parse("pi:/g/app").unwrap())
        );
    }

    #[test]
    fn enter_starts_sandboxed_and_ctrl_b_starts_bare() {
        let web = PathBuf::from("/g/web");
        let mut picker = Picker::new(vec![], vec![web.clone()]);
        let start = |sandbox, show| Outcome::Start {
            kind: Kind::Claude,
            dir: web.clone(),
            sandbox,
            show,
        };
        assert_eq!(picker.key(key(KeyCode::Enter)), start(true, true));
        assert_eq!(picker.key(ctrl('b')), start(false, true));
        let shift_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(picker.key(shift_enter), start(false, true));
        assert_eq!(picker.key(ctrl('o')), start(true, false));
    }

    #[test]
    fn tab_selects_the_kind() {
        let dirs = vec![PathBuf::from("/g/app"), PathBuf::from("/g/web")];
        let mut picker = Picker::new(vec![], dirs);
        picker.key(key(KeyCode::Down));
        assert_eq!(picker.key(key(KeyCode::Tab)), Outcome::Continue);
        assert!(matches!(picker.stage, Stage::Kind(..)));
        picker.key(key(KeyCode::Down));
        assert_eq!(
            picker.key(ctrl('b')),
            Outcome::Start {
                kind: Kind::Opencode,
                dir: PathBuf::from("/g/web"),
                sandbox: false,
                show: true,
            }
        );
        assert!(matches!(
            picker.key(key(KeyCode::Char('3'))),
            Outcome::Start {
                kind: Kind::Pi,
                sandbox: true,
                ..
            }
        ));
        picker.key(key(KeyCode::Backspace));
        assert!(matches!(picker.stage, Stage::List));
        // The list has the same row as before.
        assert_eq!(picker.row(), Some(Row::Project(PathBuf::from("/g/web"))));
        assert_eq!(picker.key(key(KeyCode::Esc)), Outcome::Cancel);
    }

    #[test]
    fn ctrl_n_asks_for_the_name_of_a_worktree() {
        let mut picker = Picker::new(vec![agent("/g/app")], vec![]);
        picker.key(ctrl('n'));
        // No name: Enter does nothing.
        assert_eq!(picker.key(key(KeyCode::Enter)), Outcome::Continue);
        for c in "fe at".chars() {
            picker.key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            picker.key(key(KeyCode::Enter)),
            Outcome::Worktree(PathBuf::from("/g/app"), "feat".to_string())
        );
        for _ in 0..5 {
            picker.key(key(KeyCode::Backspace));
        }
        assert!(matches!(picker.stage, Stage::List));
    }

    #[test]
    fn age_has_one_unit() {
        assert_eq!(age(0, 100), "");
        assert_eq!(age(100, 130), "30s");
        assert_eq!(age(100, 100 + 600), "10m");
        assert_eq!(age(100, 100 + 7200), "2h");
    }
}
