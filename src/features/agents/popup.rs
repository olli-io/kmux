//! The picker: in the slot, and `kmux pick`. One list with the agents and
//! the projects that have no agent, and a filter.

use super::{list, start, worktree};
use crate::config::Config;
use crate::domain::{Agent, AgentId, Kind, Location, Status, now_secs, sort_agents, tilde};
use crate::proto::{self, Request};
use crate::theme;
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
    widgets::{Block, Clear, List, ListItem, ListState, Padding, Paragraph},
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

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

/// The main worktree of a directory that is a linked worktree.
fn main_worktree(dir: &Path) -> Option<PathBuf> {
    let location = Location::of_canonical(dir);
    (location.dir == dir && location.worktree.is_some()).then_some(location.main)
}

/// The branch of a linked worktree, from the `HEAD` file of its git
/// directory. `None`: the worktree has no branch (a detached `HEAD`).
fn branch_name(dir: &Path) -> Option<String> {
    let dot_git = std::fs::read_to_string(dir.join(".git")).ok()?;
    let gitdir = dot_git.lines().find_map(|l| l.strip_prefix("gitdir:"))?;
    let head = std::fs::read_to_string(dir.join(gitdir.trim()).join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/")?.to_string())
}

/// The directory name.
fn dir_name(dir: &Path) -> String {
    match dir.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => tilde(dir),
    }
}

/// The main worktree and the name of a directory that the list shows below
/// its main worktree. The name is the branch, or the directory name if the
/// worktree has no branch.
type Parents = HashMap<PathBuf, (PathBuf, String)>;

/// Put each linked worktree after its main worktree, if the main worktree is
/// in the list.
fn nest(dirs: Vec<PathBuf>) -> (Vec<PathBuf>, Parents) {
    let parents: Parents = dirs
        .iter()
        .filter_map(|dir| Some((dir, main_worktree(dir)?)))
        .filter(|(_, main)| dirs.contains(main))
        .map(|(dir, main)| {
            let name = branch_name(dir).unwrap_or_else(|| dir_name(dir));
            (dir.clone(), (main, name))
        })
        .collect();
    let mut nested = Vec::with_capacity(dirs.len());
    for dir in &dirs {
        if parents.contains_key(dir) {
            continue;
        }
        nested.push(dir.clone());
        nested.extend(
            dirs.iter()
                .filter(|d| parents.get(*d).is_some_and(|(main, _)| main == dir))
                .cloned(),
        );
    }
    (nested, parents)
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
    /// The name of the new worktree in the project of this directory: a
    /// small prompt that floats on the list.
    Worktree(PathBuf, String),
    /// The question to remove this linked worktree: a small box that floats
    /// on the list. `Some`: `wt` refused with this message, and the question
    /// is to remove the worktree with `--force`.
    Remove(PathBuf, Option<String>),
    Error(String),
}

struct Picker {
    agents: Vec<Agent>,
    /// A linked worktree is after its main worktree.
    dirs: Vec<PathBuf>,
    /// The directories that the list shows below their main worktree.
    parents: Parents,
    query: String,
    cursor: usize,
    stage: Stage,
    /// Draw a box with a border at the center of the terminal, and the
    /// BACKDROP color outside it: the picker in the slot.
    border: bool,
    /// `wt` makes the worktree: the worktree prompt shows its command.
    busy: bool,
    /// The frame of the symbol of a working agent.
    frame: usize,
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
    /// Remove the linked worktree. `force`: also with changes that are not
    /// committed.
    Remove {
        dir: PathBuf,
        force: bool,
    },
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
        let (dirs, parents) = nest(dirs);
        Picker {
            agents,
            dirs,
            parents,
            query: String::new(),
            cursor: 0,
            stage: Stage::List,
            border: false,
            busy: false,
            frame: 0,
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
        // The filter also reads the branch of a worktree.
        let hit = |text: String, dir: &PathBuf| {
            let branch = self.parents.get(dir).map(|(_, name)| name.to_lowercase());
            words
                .iter()
                .all(|w| text.contains(w) || branch.as_ref().is_some_and(|b| b.contains(w)))
        };
        let typed = typed_dir(&self.query);
        let is_typed = |dir: &PathBuf| typed.as_ref() == Some(dir);
        let agent_row = |agent: &Agent| Row::Agent(Box::new(agent.clone()));
        let mut rows: Vec<Row> = self
            .agents
            .iter()
            .filter(|agent| !self.dirs.contains(&agent.dir))
            .filter(|agent| is_typed(&agent.dir) || hit(agent_text(agent), &agent.dir))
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
                if is_typed(dir) || hit(dir_text(dir), dir) {
                    rows.push(Row::Project(dir.clone()));
                }
                continue;
            }
            rows.extend(
                here.filter(|agent| is_typed(dir) || hit(agent_text(agent), dir))
                    .map(agent_row),
            );
        }
        rows
    }

    /// The text of a row for its directory. A project of the list shows its
    /// directory name. `~`, `~/.config` and a directory that is not in the
    /// list show the path. A worktree below its main worktree shows a guide
    /// (`| `, or `╰ ` for the last one, as the tree of the editor) and its
    /// name.
    fn label(&self, rows: &[Row], index: usize) -> (Option<char>, String) {
        let dir = rows[index].dir();
        let Some((main, name)) = self.parents.get(dir) else {
            let path = tilde(dir);
            let project = self.dirs.contains(dir) && path != "~" && path != "~/.config";
            return (None, if project { dir_name(dir) } else { path });
        };
        let last = rows
            .get(index + 1)
            .is_none_or(|next| self.parents.get(next.dir()).map(|(main, _)| main) != Some(main));
        (Some(if last { '╰' } else { '|' }), name.clone())
    }

    fn any_working(&self) -> bool {
        let working = |agent: &Agent| agent.status == Some(Status::Working);
        self.agents.iter().any(working)
    }

    fn row(&self) -> Option<Row> {
        self.rows().into_iter().nth(self.cursor)
    }

    fn len(&self) -> usize {
        match self.stage {
            Stage::List => self.rows().len(),
            Stage::Kind(..) => Kind::ALL.len(),
            // The prompt has no cursor in the list.
            Stage::Worktree(..) | Stage::Remove(..) | Stage::Error(_) => 0,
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

    /// The directories after the removal of a worktree.
    fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        (self.dirs, self.parents) = nest(dirs);
    }

    /// An action failed. `wt` refused to remove a worktree: ask to remove it
    /// with `--force`.
    fn fail(&mut self, message: String) {
        self.stage = match std::mem::replace(&mut self.stage, Stage::List) {
            Stage::Remove(dir, None) => Stage::Remove(dir, Some(message)),
            _ => Stage::Error(message),
        };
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
        // A terminal in a tmux popup can give no Ctrl+Enter: Ctrl+s is the
        // same key.
        let sandbox = ctrl && matches!(key.code, KeyCode::Enter | KeyCode::Char('s'));
        // Shift+Enter starts nothing.
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let enter = (key.code == KeyCode::Enter && !shift) || sandbox;
        match (&mut self.stage, key.code) {
            (Stage::Error(_), _) => self.stage = Stage::List,
            (_, KeyCode::Esc) => return Outcome::Cancel,
            (_, KeyCode::Char('c')) if ctrl => return Outcome::Cancel,
            (Stage::List | Stage::Kind(..), KeyCode::Down) => self.step(true),
            (Stage::List | Stage::Kind(..), KeyCode::Up) => self.step(false),
            (Stage::List | Stage::Kind(..), KeyCode::Char('j')) if ctrl => self.step(true),
            (Stage::List | Stage::Kind(..), KeyCode::Char('k' | 'p')) if ctrl => self.step(false),

            (Stage::List, _) if enter => match self.row() {
                Some(Row::Agent(agent)) if !sandbox => return Outcome::Show(agent.id.clone()),
                Some(row) => return Self::start(Kind::ALL[0], row.dir(), sandbox, true),
                None => {}
            },
            (Stage::List, KeyCode::Tab) => {
                if let Some(row) = self.row() {
                    self.stage = Stage::Kind(row.dir().clone(), 0);
                }
            }
            (Stage::List, KeyCode::Char('o')) if ctrl => {
                if let Some(Row::Project(dir)) = self.row() {
                    return Self::start(Kind::ALL[0], &dir, false, false);
                }
            }
            (Stage::List, KeyCode::Char('n')) if ctrl => {
                if let Some(row) = self.row() {
                    self.stage = Stage::Worktree(row.dir().clone(), String::new());
                }
            }
            (Stage::List, KeyCode::Char('d')) if ctrl => {
                if let Some(row) = self.row() {
                    let dir = row.dir().clone();
                    self.stage = if main_worktree(&dir).is_some() {
                        Stage::Remove(dir, None)
                    } else {
                        Stage::Error(format!("{} is not a linked worktree", tilde(&dir)))
                    };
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
                return Self::start(Kind::ALL[*cursor], dir, sandbox, true);
            }
            (Stage::Kind(dir, _), KeyCode::Char(c @ '1'..='3')) => {
                return Self::start(Kind::ALL[c as usize - '1' as usize], dir, false, true);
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

            (Stage::Remove(dir, refused), KeyCode::Char('y')) => {
                return Outcome::Remove {
                    dir: dir.clone(),
                    force: refused.is_some(),
                };
            }
            (Stage::Remove(..), _) => self.stage = Stage::List,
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
            // The worktree prompts float on the list.
            Stage::List | Stage::Worktree(..) | Stage::Remove(..) => {
                let rows = self.rows();
                (
                    input(
                        &[
                            ("enter", "show"),
                            ("ctrl-enter", "sandbox"),
                            ("tab", "pick agent"),
                        ],
                        "filter",
                        &self.query,
                    ),
                    rows.iter()
                        .enumerate()
                        .map(|(i, row)| row_line(row, self.label(&rows, i), now, self.frame))
                        .collect(),
                    footer(&[
                        ("o", "start in background"),
                        ("n", "new worktree"),
                        ("d", "delete worktree"),
                        ("x", "kill"),
                        ("s", "sandbox"),
                    ]),
                )
            }
            Stage::Kind(dir, _) => (
                input(
                    &[
                        ("enter", "start"),
                        ("ctrl-enter", "sandbox"),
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
            Stage::Error(message) => (
                Line::styled("error", Style::default().fg(DANGER)),
                message.lines().map(|l| Line::raw(l.to_string())).collect(),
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
            Stage::List | Stage::Worktree(..) | Stage::Remove(..) => Some(self.cursor),
            Stage::Kind(_, cursor) => Some(cursor),
            Stage::Error(_) => None,
        });
        f.render_stateful_widget(list, body, &mut state);
        f.render_widget(rule(), rule_bottom);
        f.render_widget(Paragraph::new(hint), indent(foot));

        let (title, width, lines) = match &self.stage {
            Stage::Worktree(dir, name) => {
                let note = if self.busy {
                    format!("wt switch --create {name} ...")
                } else {
                    format!("in the project of {}", tilde(dir))
                };
                let name = Line::from(vec![
                    Span::raw(format!("name: {name}")),
                    Span::styled("▏", dim),
                ]);
                (" new worktree ", 50, vec![name, Line::styled(note, dim)])
            }
            Stage::Remove(dir, refused) => {
                (" delete worktree ", 60, self.remove_lines(dir, refused))
            }
            _ => return,
        };
        let area = prompt_area(area, width, lines.len() as u16);
        let block = Block::bordered()
            .border_style(Style::default().fg(KEY))
            .title(title)
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        f.render_widget(Clear, area);
        f.buffer_mut().set_style(area, Style::default().fg(TEXT));
        f.render_widget(block, area);
        f.render_widget(Paragraph::new(lines), inner);
    }

    /// The text of the question to remove a worktree: the directory, what
    /// goes with it, the message of `wt` if it refused, and the keys.
    fn remove_lines(&self, dir: &Path, refused: &Option<String>) -> Vec<Line<'static>> {
        let dim = Style::default().fg(DIM);
        let danger = Style::default().fg(DANGER);
        let mut lines = vec![Line::raw(tilde(dir))];
        if self.busy {
            lines.push(Line::styled("wt remove ...", dim));
            return lines;
        }
        let agents = self.agents.iter().filter(|a| a.dir == dir).count();
        if agents > 0 {
            lines.push(Line::styled(format!("agents that stop: {agents}"), danger));
        }
        let yes = match refused {
            Some(message) => {
                // The first rows of the message have the cause.
                let rows = message.lines().take(4);
                lines.extend(rows.map(|l| Line::styled(l.to_string(), danger)));
                "force: lose the changes"
            }
            None => {
                lines.push(Line::styled("the branch also, if it is merged", dim));
                "delete"
            }
        };
        let mut keys = key_spans(&[("y", yes), ("n", "cancel")]);
        keys.pop();
        lines.push(Line::from(keys));
        lines
    }
}

/// The box of a worktree prompt: small, at the center of the picker. It has
/// space for `lines` rows of text.
fn prompt_area(area: Rect, width: u16, lines: u16) -> Rect {
    let width = area.width.min(width);
    let height = area.height.min(lines + 2);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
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

// BORDER is the `pane-border-style` color of tmux.conf.
const BORDER: Color = theme::BG5_HARD;
const BACKDROP: Color = theme::BG_DIM;

const TEXT: Color = theme::FG0;
const DIM: Color = theme::GREY1;
const KEY: Color = theme::YELLOW;
/// The guides of the worktrees: the color of the tree guides of the editor.
const GUIDE: Color = theme::YELLOW;
const SELECTED_BG: Color = theme::BG1;
const DANGER: Color = theme::RED;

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

/// The label first: the guide of the tree after an indent, if the row has
/// one, and the name. The name of an agent has the color of its status, and
/// the symbol of the status is after it. An agent then has its age, kind and
/// title.
fn row_line(row: &Row, label: (Option<char>, String), now: u64, frame: usize) -> Line<'static> {
    let dim = Style::default().fg(DIM);
    let (glyph, name) = label;
    let mut spans: Vec<Span> = glyph
        .map(|glyph| Span::styled(format!("  {glyph} "), Style::default().fg(GUIDE)))
        .into_iter()
        .collect();
    match row {
        Row::Project(_) => spans.push(Span::raw(name)),
        Row::Agent(agent) => {
            let mut stats = vec![age(agent.status_ts, now), agent.kind_text()];
            stats.retain(|part| !part.is_empty());
            let (symbol, style) = status_mark(agent.status, frame);
            spans.push(Span::styled(name, style));
            if let Some(symbol) = symbol {
                spans.push(Span::styled(format!(" {symbol}"), style));
            }
            spans.push(Span::styled(format!("  {}  ", stats.join("  ")), dim));
            spans.push(Span::raw(agent.title.clone()));
        }
    }
    Line::from(spans)
}

/// The symbol of an agent with no status, from the Nerd Fonts: U+EABC.
const IDLE: char = '\u{eabc}';

/// The symbol of a paused agent, from the Nerd Fonts: `nf-md-circle_outline`.
/// It is the ring that the frames of `WORKING` turn on.
const PAUSED: char = '\u{f0766}';

/// The frames of the symbol of a working agent, from the Nerd Fonts:
/// `nf-extra-progress_spinner_1` to `6`.
const WORKING: [char; 6] = [
    '\u{ee06}', '\u{ee07}', '\u{ee08}', '\u{ee09}', '\u{ee0a}', '\u{ee0b}',
];

/// The time of one frame of the symbol of a working agent.
const SPIN: Duration = Duration::from_millis(100);

/// The symbol and the style of a status. `frame` is the frame of the symbol
/// of a working agent. An agent with no status has `IDLE` and the color of
/// the text.
fn status_mark(status: Option<Status>, frame: usize) -> (Option<char>, Style) {
    let (symbol, color) = match status {
        Some(Status::Working) => (Some(WORKING[frame % WORKING.len()]), theme::BLUE),
        Some(Status::Waiting) => (Some('!'), DANGER),
        Some(Status::Done) => (Some('✓'), theme::GREEN),
        Some(Status::Paused) => (Some(PAUSED), theme::PURPLE),
        None => return (Some(IDLE), Style::default()),
    };
    (symbol, Style::default().fg(color))
}

/// The next message of a channel. `None`: no message came in the time of
/// `tick`.
pub fn recv<T>(rx: &Receiver<T>, tick: Option<Duration>) -> Result<Option<T>> {
    let Some(tick) = tick else {
        return Ok(Some(rx.recv()?));
    };
    match rx.recv_timeout(tick) {
        Ok(msg) => Ok(Some(msg)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(e @ RecvTimeoutError::Disconnected) => Err(e.into()),
    }
}

fn next_input(tick: Option<Duration>) -> Result<Input> {
    loop {
        if let Some(tick) = tick
            && !event::poll(tick)?
        {
            return Ok(Input::Redraw);
        }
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
    match outcome {
        Outcome::Continue | Outcome::Cancel => return Ok(false),
        Outcome::Show(id) => show(tmux, id, picker.on_error.take())?,
        Outcome::Start {
            kind,
            dir,
            sandbox,
            show: true,
        } => {
            let id = start(tmux, config, kind, Some(&dir), sandbox)?;
            show(tmux, id, picker.on_error.take())?;
        }
        Outcome::Start {
            kind, dir, sandbox, ..
        } => {
            start(tmux, config, kind, Some(&dir), sandbox)?;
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
        Outcome::Remove { dir, force } => {
            worktree::remove(&dir, force)?;
            // The directory of these agents is gone.
            for agent in picker.agents.iter().filter(|a| a.dir == dir) {
                let agent = agent.id.clone();
                let _ = proto::call(tmux.socket(), &Request::Kill { agent });
            }
            picker.stage = Stage::List;
            picker.set_dirs(picker_dirs(&config.project_roots()));
            picker.reload(agents(tmux));
            return Ok(false);
        }
        Outcome::Worktree(dir, name) => {
            let path = worktree::add(&dir, &name)?;
            let kind = Kind::ALL[0];
            let id = start(tmux, config, kind, Some(&path), false)?;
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
    mut next: impl FnMut(Option<Duration>) -> Result<Input>,
) -> Result<bool> {
    let mut picker = Picker::new(agents(tmux), picker_dirs(&config.project_roots()));
    picker.border = border;
    picker.on_error = on_error;
    let mut terminal = ratatui::init();
    // Ctrl+Enter is a key of its own only with extended keys: modifyOtherKeys
    // for tmux (`extended-keys on`), the kitty protocol for a terminal.
    let _ = execute!(
        std::io::stdout(),
        Print(EXTENDED_KEYS_ON),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    let start = Instant::now();
    let result = (|| -> Result<bool> {
        loop {
            picker.frame = (start.elapsed().as_millis() / SPIN.as_millis()) as usize;
            terminal.draw(|f| picker.draw(f, now_secs()))?;
            // The timer of the animation runs only while an agent works.
            let key = match next(picker.any_working().then_some(SPIN))? {
                Input::Key(key) => key,
                Input::Redraw => continue,
                Input::Close => return Ok(false),
            };
            let outcome = picker.key(key);
            if outcome == Outcome::Cancel {
                return Ok(false);
            }
            // `wt` can run hooks: show that the work is in progress.
            if matches!(outcome, Outcome::Worktree(..) | Outcome::Remove { .. }) {
                picker.busy = true;
                terminal.draw(|f| picker.draw(f, now_secs()))?;
            }
            let done = act(tmux, config, &mut picker, outcome);
            picker.busy = false;
            match done {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(e) => picker.fail(format!("{e:#}")),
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
        // An agent of no project is first.
        picker.query.clear();
        picker.agents.push(agent("/other"));
        assert!(matches!(&picker.rows()[0], Row::Agent(a) if a.dir.ends_with("other")));
    }

    #[test]
    fn enter_starts_bare_and_ctrl_enter_starts_sandboxed() {
        let web = PathBuf::from("/g/web");
        let mut picker = Picker::new(vec![], vec![web.clone()]);
        let start = |sandbox, show| Outcome::Start {
            kind: Kind::Claude,
            dir: web.clone(),
            sandbox,
            show,
        };
        assert_eq!(picker.key(key(KeyCode::Enter)), start(false, true));
        assert_eq!(picker.key(ctrl('s')), start(true, true));
        let ctrl_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
        assert_eq!(picker.key(ctrl_enter), start(true, true));
        assert_eq!(picker.key(ctrl('o')), start(false, false));
        let shift_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(picker.key(shift_enter), Outcome::Continue);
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
            picker.key(ctrl('s')),
            Outcome::Start {
                kind: Kind::Opencode,
                dir: PathBuf::from("/g/web"),
                sandbox: true,
                show: true,
            }
        );
        assert!(matches!(
            picker.key(key(KeyCode::Char('3'))),
            Outcome::Start {
                kind: Kind::Pi,
                sandbox: false,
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

    /// The rows of the picker on a terminal of 80 x 20.
    fn screen(picker: &Picker) -> Vec<String> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| picker.draw(f, 0)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..20)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn a_worktree_is_below_its_main_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(app.join(".git/worktrees")).unwrap();
        // `app-x` is between `app` and its worktrees in the sorted list.
        std::fs::create_dir(root.join("app-x")).unwrap();
        for name in ["app.feat", "app.fix"] {
            let dir = root.join(name);
            std::fs::create_dir(&dir).unwrap();
            let gitdir = format!("gitdir: {}/.git/worktrees/{name}\n", app.display());
            std::fs::write(dir.join(".git"), gitdir).unwrap();
        }
        // `app.feat` has a branch, `app.fix` has none.
        let admin = app.join(".git/worktrees/app.feat");
        std::fs::create_dir(&admin).unwrap();
        std::fs::write(admin.join("HEAD"), "ref: refs/heads/feat/login\n").unwrap();
        let mut pi = agent(&root.join("app.fix").display().to_string());
        pi.title = "fix it".to_string();
        let mut picker = Picker::new(vec![pi], project_dirs(std::slice::from_ref(&root)));
        let names: Vec<_> = picker.rows().iter().map(|r| r.dir().clone()).collect();
        let dirs = ["app", "app.feat", "app.fix", "app-x"].map(|name| root.join(name));
        assert_eq!(names, dirs);
        let rows = screen(&picker);
        assert_eq!(rows[2].trim_end(), "▌ app");
        assert_eq!(rows[3].trim_end(), "    | feat/login");
        assert_eq!(rows[4].trim_end(), "    ╰ app.fix \u{eabc}  pi  fix it");
        assert_eq!(rows[5].trim_end(), "  app-x");
        // The filter reads the path and the branch.
        picker.query = "app.feat".to_string();
        assert_eq!(screen(&picker)[2].trim_end(), "▌   ╰ feat/login");
        picker.query = "feat/login".to_string();
        assert_eq!(screen(&picker)[2].trim_end(), "▌   ╰ feat/login");
        // A directory that is not in the list shows its path.
        picker.query.clear();
        picker.agents.push(agent("/other"));
        assert_eq!(
            screen(&picker)[2].trim_end(),
            "▌ /other \u{eabc}  pi  fix login"
        );
    }

    #[test]
    fn the_name_of_an_agent_has_the_color_and_the_symbol_of_its_status() {
        let name_at = |status, frame| {
            let mut agent = agent("/g/app");
            agent.status = status;
            let label = (None, "app".to_string());
            let line = row_line(&Row::Agent(Box::new(agent)), label, 0, frame);
            assert_eq!(line.spans[0].content, "app");
            // The symbol has the style of the name. A working agent has none.
            let symbol = line.spans[1].content.to_string();
            let symbol = (line.spans[1].style == line.spans[0].style).then_some(symbol);
            (line.spans[0].style.fg, symbol)
        };
        let name = |status| name_at(status, 0);
        let mark = |symbol: &str| Some(symbol.to_string());
        // The symbol of a working agent has 6 frames.
        let working = |frame| name_at(Some(Status::Working), frame);
        assert_eq!(working(0), (Some(theme::BLUE), mark(" \u{ee06}")));
        assert_eq!(working(5), (Some(theme::BLUE), mark(" \u{ee0b}")));
        assert_eq!(working(6), working(0));
        assert_eq!(name(Some(Status::Waiting)), (Some(theme::RED), mark(" !")));
        assert_eq!(name(Some(Status::Done)), (Some(theme::GREEN), mark(" ✓")));
        assert_eq!(
            name(Some(Status::Paused)),
            (Some(theme::PURPLE), mark(" \u{f0766}"))
        );
        assert_eq!(name(None), (None, mark(" \u{eabc}")));
        // A project has no status color.
        let label = (None, "app".to_string());
        let line = row_line(&Row::Project(PathBuf::from("/g/app")), label, 0, 0);
        assert_eq!(line.spans[0].style.fg, None);
    }

    #[test]
    fn the_worktree_prompt_is_a_small_box_on_the_list() {
        let dirs = vec![PathBuf::from("/g/app"), PathBuf::from("/g/web")];
        let mut picker = Picker::new(vec![], dirs);
        picker.key(ctrl('n'));
        for c in "feat".chars() {
            picker.key(key(KeyCode::Char(c)));
        }
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| picker.draw(f, 0)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rows: Vec<String> = (0..20)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        // The list stays below the prompt.
        assert!(rows[2].contains("▌ app"), "{rows:?}");
        let top = rows
            .iter()
            .position(|r| r.contains(" new worktree "))
            .unwrap();
        assert_eq!(top, 8);
        assert_eq!(rows[top].trim().chars().count(), 50);
        assert!(rows[top + 1].contains("name: feat"));
        assert!(rows[top + 2].contains("in the project of /g/app"));
        assert!(rows[top + 3].contains("└"));
        picker.busy = true;
        terminal.draw(|f| picker.draw(f, 0)).unwrap();
        let buffer = terminal.backend().buffer();
        let row: String = (0..80)
            .map(|x| buffer[(x, top as u16 + 2)].symbol())
            .collect();
        assert!(row.contains("wt switch --create feat ..."), "{row:?}");
    }
    #[test]
    fn ctrl_d_asks_before_it_removes_a_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(app.join(".git/worktrees")).unwrap();
        let feat = root.join("app.feat");
        std::fs::create_dir(&feat).unwrap();
        let gitdir = format!("gitdir: {}/.git/worktrees/app.feat\n", app.display());
        std::fs::write(feat.join(".git"), gitdir).unwrap();
        let pi = agent(&feat.display().to_string());
        let mut picker = Picker::new(vec![pi], project_dirs(std::slice::from_ref(&root)));
        // The main worktree is not removed.
        picker.key(ctrl('d'));
        assert!(matches!(&picker.stage, Stage::Error(e) if e.contains("not a linked worktree")));
        picker.key(key(KeyCode::Enter));
        picker.key(key(KeyCode::Down));
        picker.key(ctrl('d'));
        assert!(matches!(&picker.stage, Stage::Remove(dir, None) if *dir == feat));
        let text = screen(&picker).join("\n");
        assert!(text.contains(" delete worktree "), "{text}");
        assert!(text.contains("agents that stop: 1"), "{text}");
        assert!(text.contains("y -> delete | n -> cancel"), "{text}");
        // A key that is not `y` goes back to the list.
        assert_eq!(picker.key(key(KeyCode::Char('n'))), Outcome::Continue);
        assert!(matches!(picker.stage, Stage::List));
        picker.key(ctrl('d'));
        let remove = |force| Outcome::Remove {
            dir: feat.clone(),
            force,
        };
        assert_eq!(picker.key(key(KeyCode::Char('y'))), remove(false));
        picker.busy = true;
        assert!(screen(&picker).join("\n").contains("wt remove ..."));
        picker.busy = false;
        // `wt` refused: the question is to remove it with `--force`.
        picker.fail("wt: changes".to_string());
        assert!(matches!(&picker.stage, Stage::Remove(_, Some(_))));
        let text = screen(&picker).join("\n");
        assert!(text.contains("wt: changes"), "{text}");
        assert!(text.contains("y -> force: lose the changes"), "{text}");
        assert_eq!(picker.key(key(KeyCode::Char('y'))), remove(true));
        picker.fail("wt: no".to_string());
        assert!(matches!(&picker.stage, Stage::Error(e) if e == "wt: no"));
    }
}
