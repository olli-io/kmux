//! Drawing of the sidebar: three lines and a divider for each agent (8.1).
//! The layout is the workmux `tiles` layout. The colours are gruvbox material dark.

use super::SPIN;
use super::app::{App, Mode, TILE_PITCH, hops};
use super::keymap::HELP;
use crate::config::Align;
use crate::domain::{Agent, GitStatus, Status};
use crate::theme;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph, Wrap},
};
use std::time::Instant;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The background of the sidebar.
const BG: Color = theme::BG_DIM;
const SELECTED_BG: Color = theme::BG0;
const ON_VIEW_FG: Color = theme::FG1;
const DIMMED: Color = theme::GREY1;
/// The stripe and the icon of an agent with no status.
const NO_STATUS: Color = theme::GREY0;
const SELECTED_DIMMED: Color = theme::GREY2;
const TEXT: Color = theme::FG0;
const BORDER: Color = theme::BG5;
const INFO: Color = theme::BLUE;
const SUCCESS: Color = theme::GREEN;
const WARNING: Color = theme::YELLOW;
const DANGER: Color = theme::RED;
const ACCENT: Color = theme::PURPLE;
const PAUSED: Color = theme::PURPLE;
/// Stripe (1), space (2) and gap (2) on the left and a margin (1) on the right. The
/// icon is between the stripe and the gap.
const CHROME: usize = 6;

/// Cut a string to a display width. A cut string ends with `…`.
pub fn fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// The time since the last status change.
pub fn elapsed(status_ts: u64, now: u64) -> String {
    if status_ts == 0 {
        return String::new();
    }
    let secs = now.saturating_sub(status_ts);
    match secs {
        0..3600 => format!("{}:{:02}", secs / 60, secs % 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

fn status_color(status: Option<Status>) -> Color {
    match status {
        Some(Status::Working) => INFO,
        Some(Status::Waiting) => DANGER,
        Some(Status::Done) => SUCCESS,
        Some(Status::Paused) => PAUSED,
        None => NO_STATUS,
    }
}

/// An icon: three rows, one row for each line of a tile.
type Icon = [&'static str; 3];

/// The columns of an icon.
const ICON_WIDTH: usize = 3;

// The icons are braille dots. Their lines are two dots thick. An empty cell
// is U+2800.
/// The frames of a hop: the icon at rest, then each step up.
type Hop = [Icon; 3];

/// The spinner frames that an icon rests between two hops.
const HOP_REST: usize = 8;

/// The spinner frames of one hop and its rest.
const HOP_CYCLE: usize = 4 + HOP_REST;

/// The number of hops for a status that the agent on view gets.
const ON_VIEW_HOPS: usize = 3;

const DONE: Hop = [
    ["\u{2800}\u{2800}⣤", "⣤⣸⠇", "⠈⠋\u{2800}"],
    ["\u{2800}⢀⡶", "⢶⣼⠃", "\u{2800}⠁\u{2800}"],
    ["\u{2800}⢠⡟", "⠻⡾⠁", "\u{2800}\u{2800}\u{2800}"],
];

const WAITING: Hop = [
    ["⣠⠤⣄", "\u{2800}⠴⠋", "\u{2800}⠛\u{2800}"],
    ["⠴⠒⣦", "\u{2800}⣚⠁", "\u{2800}⠉\u{2800}"],
    ["⠚⢉⡷", "\u{2800}⣭\u{2800}", "\u{2800}\u{2800}\u{2800}"],
];

/// A pause symbol: two bars that have no outer corners.
const PAUSED_ICON: Icon = ["⣠\u{2800}⣄", "⣿\u{2800}⣿", "⠙\u{2800}⠋"];

/// The frames of the animation: two arcs turn about the centre.
const WORKING: [Icon; 10] = [
    ["⢠⣤⡄", "\u{2800}\u{2800}\u{2800}", "⠘⠛⠃"],
    ["\u{2800}⣤⣄", "\u{2800}\u{2800}\u{2800}", "⠙⠛\u{2800}"],
    ["\u{2800}⢠⣄", "⣀\u{2800}⠉", "⠙⠃\u{2800}"],
    ["\u{2800}\u{2800}⣄", "⣤\u{2800}⠛", "⠙\u{2800}\u{2800}"],
    ["\u{2800}\u{2800}⣀", "⣶\u{2800}⠿", "⠉\u{2800}\u{2800}"],
    [
        "\u{2800}\u{2800}\u{2800}",
        "⣿\u{2800}⣿",
        "\u{2800}\u{2800}\u{2800}",
    ],
    ["⣀\u{2800}\u{2800}", "⠿\u{2800}⣶", "\u{2800}\u{2800}⠉"],
    ["⣠\u{2800}\u{2800}", "⠛\u{2800}⣤", "\u{2800}\u{2800}⠋"],
    ["⣠⡄\u{2800}", "⠉\u{2800}⣀", "\u{2800}⠘⠋"],
    ["⣠⣤\u{2800}", "\u{2800}\u{2800}\u{2800}", "\u{2800}⠛⠋"],
];

/// An agent with no status: the ring that the frames of `WORKING` turn on.
const NO_STATUS_ICON: Icon = ["⣠⣤⣄", "⣿\u{2800}⣿", "⠙⠛⠋"];

/// An icon that hops: up through its frames, down again, then a rest.
/// Frame 0 is the icon at rest.
fn hop(frames: &Hop, frame: usize) -> Icon {
    let hop = HOP_CYCLE - HOP_REST;
    let step = match frame % HOP_CYCLE {
        i if i < frames.len() => i,
        i if i < hop => hop - i,
        _ => 0,
    };
    frames[step]
}

fn icon(status: Option<Status>, frame: usize) -> Icon {
    match status {
        Some(Status::Working) => WORKING[frame % WORKING.len()],
        Some(Status::Waiting) => hop(&WAITING, frame),
        Some(Status::Done) => hop(&DONE, frame),
        Some(Status::Paused) => PAUSED_ICON,
        None => NO_STATUS_ICON,
    }
}

/// The frame for the icon of an agent. `None`: the icon is still.
/// `frame`: the spinner frame. `now`: the unix time.
fn icon_frame(app: &App, agent: &Agent, frame: usize, now: u64, at: Instant) -> Option<usize> {
    if agent.status == Some(Status::Working) {
        return Some(frame);
    }
    if !matches!(agent.status, Some(Status::Waiting | Status::Done)) {
        return None;
    }
    // The user looks at the agent on view: its icon hops a small number of
    // times, from the time of the status.
    if let Some(since) = app.status_on_view(agent) {
        let frames = at.saturating_duration_since(since).as_millis() / SPIN.as_millis();
        return Some(frames as usize).filter(|f| *f < ON_VIEW_HOPS * HOP_CYCLE);
    }
    hops(agent, now).then_some(frame)
}

/// An icon moves: the animation timer must run.
pub fn animates(app: &App, now: u64, at: Instant) -> bool {
    app.agents()
        .iter()
        .any(|agent| icon_frame(app, agent, 0, now, at).is_some())
}

fn width_of(spans: &[Span]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// The diff statistics, as workmux draws them: committed lines dim, then
/// `*` and the lines that are not committed. `R` first while a rebase is in
/// progress. Parts are dropped until the result is not wider than `max_width`.
pub fn git_stats(status: &GitStatus, max_width: usize) -> Vec<Span<'static>> {
    let has_committed = status.lines_added > 0 || status.lines_removed > 0;
    let has_uncommitted =
        status.uncommitted_added > 0 || status.uncommitted_removed > 0 || status.is_dirty;
    // All changes are uncommitted: the committed part would say the same.
    let all_uncommitted = has_uncommitted
        && status.uncommitted_added == status.lines_added
        && status.uncommitted_removed == status.lines_removed;

    let counts = |added: usize, removed: usize, modifier: Modifier| {
        let style = |color| Style::default().fg(color).add_modifier(modifier);
        let added = (added > 0).then(|| Span::styled(format!("+{added}"), style(SUCCESS)));
        let removed = (removed > 0).then(|| Span::styled(format!("-{removed}"), style(DANGER)));
        added.into_iter().chain(removed).collect::<Vec<_>>()
    };
    let rebase: Vec<Span> = status
        .is_rebasing
        .then(|| Span::styled("R", Style::default().fg(WARNING)))
        .into_iter()
        .collect();
    let mut uncommitted = Vec::new();
    if has_uncommitted {
        uncommitted.push(Span::styled("*", Style::default().fg(ACCENT)));
        uncommitted.extend(counts(
            status.uncommitted_added,
            status.uncommitted_removed,
            Modifier::empty(),
        ));
    }
    let committed = if has_committed && !all_uncommitted {
        counts(status.lines_added, status.lines_removed, Modifier::DIM)
    } else {
        Vec::new()
    };

    // In the order of priority: all, no committed part, the rebase mark only.
    let candidates = [
        [rebase.clone(), committed, uncommitted.clone()].concat(),
        [rebase.clone(), uncommitted].concat(),
        rebase,
    ];
    for parts in candidates {
        let width = width_of(&parts) + parts.len().saturating_sub(1);
        if width > 0 && width <= max_width {
            let mut spans = Vec::with_capacity(parts.len() * 2);
            for part in parts {
                if !spans.is_empty() {
                    spans.push(Span::raw(" "));
                }
                spans.push(part);
            }
            return spans;
        }
    }
    Vec::new()
}

/// `left`, spaces, `right`: exactly `width` columns if `right` is not wider.
fn spread(
    left: &str,
    left_style: Style,
    right: Vec<Span<'static>>,
    width: usize,
) -> Vec<Span<'static>> {
    let right_width = width_of(&right);
    let room = width.saturating_sub(right_width + usize::from(right_width > 0));
    let left = fit(left, room);
    let gap = width.saturating_sub(left.width() + right_width);
    let mut spans = vec![Span::styled(left, left_style), Span::raw(" ".repeat(gap))];
    spans.extend(right);
    spans
}

/// The three lines of one tile.
pub fn tile(
    agent: &Agent,
    on_view: bool,
    selected: bool,
    width: usize,
    frame: usize,
    now: u64,
) -> [Line<'static>; 3] {
    let status_style = Style::default().fg(status_color(agent.status));
    let stripe = status_style;
    let mut icon_style = status_style;
    if agent.seen && agent.status != Some(Status::Working) {
        icon_style = icon_style.add_modifier(Modifier::DIM);
    }
    let (text_dim, title_style) = if selected {
        let style = Style::default().fg(SELECTED_DIMMED);
        (style, style)
    } else {
        (
            Style::default().fg(TEXT).add_modifier(Modifier::DIM),
            Style::default().fg(DIMMED),
        )
    };
    let mut primary_style = if on_view {
        Style::default().fg(ON_VIEW_FG).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT)
    };
    if selected {
        primary_style = primary_style.fg(WARNING);
    }

    // The worktree name contains the project name, thus line two has the kind
    // only, and the sandbox if the agent has one.
    let primary = agent.worktree.as_deref().unwrap_or(&agent.project);
    let body = width.saturating_sub(CHROME + ICON_WIDTH);
    let time = Span::styled(elapsed(agent.status_ts, now), text_dim);
    let stats = agent
        .git
        .as_ref()
        .map_or_else(Vec::new, |git| git_stats(git, body));
    let mark = if agent.external_clients > 0 {
        vec![Span::styled("[T]", Style::default().fg(DIMMED))]
    } else {
        Vec::new()
    };

    let icon = icon(agent.status, frame);
    let line = |icon: Span<'static>, body: Vec<Span<'static>>| {
        let mut spans = vec![Span::styled("█  ", stripe), icon, Span::raw("  ")];
        spans.extend(body);
        spans.push(Span::raw(" "));
        let bg = if selected { SELECTED_BG } else { BG };
        for span in &mut spans {
            span.style = span.style.bg(bg);
        }
        Line::from(spans)
    };
    [
        line(
            Span::styled(icon[0], icon_style),
            spread(primary, primary_style, vec![time], body),
        ),
        line(
            Span::styled(icon[1], icon_style),
            spread(&agent.kind_text(), text_dim, stats, body),
        ),
        line(
            Span::styled(icon[2], icon_style),
            spread(&agent.title, title_style, mark, body),
        ),
    ]
}

/// The question before a kill or a restart. It is an overlay: it takes no
/// rows of the layout, thus the list does not move.
fn confirm_line(app: &App) -> Option<Line<'static>> {
    let (verb, id) = match &app.mode {
        Mode::ConfirmStop(id) => ("kill", id),
        Mode::ConfirmRestart(id) => ("restart", id),
        _ => return None,
    };
    let name = app
        .agents()
        .iter()
        .find(|a| &a.id == id)
        .map_or_else(|| id.to_string(), |a| format!("{} · {}", a.kind, a.label()));
    Some(Line::styled(
        format!("{verb} {name}? y/n"),
        Style::default().fg(DANGER),
    ))
}

fn footer_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(message) = &app.message {
        lines.push(Line::styled(message.clone(), Style::default().fg(DANGER)));
    }
    if let Some(snapshot) = &app.snapshot {
        for warning in &snapshot.warnings {
            lines.push(Line::styled(
                format!("! {warning}"),
                Style::default().fg(WARNING),
            ));
        }
    }
    lines
}

/// The rows below the list: the key of the help at the center, or in the
/// help mode each key with its action. The keys are yellow, the text is
/// dimmed. The rows of the help mode are at the left, after one column of
/// space.
fn hint_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let key_style = Style::default().fg(WARNING);
    let text_style = Style::default().fg(DIMMED);
    if app.mode != Mode::Help {
        if app.keys.contains_key(&'?') {
            return Vec::new();
        }
        let spans = vec![
            Span::styled("?", key_style),
            Span::styled(" -> keybinds", text_style),
        ];
        return vec![Line::from(spans).alignment(Alignment::Center)];
    }
    let mut entries: Vec<(String, String)> = HELP
        .iter()
        .filter(|(key, _)| !app.keys.keys().any(|c| c.to_string() == *key))
        .map(|(keys, text)| (keys.to_string(), text.to_string()))
        .collect();
    // The keys of the config, each with its label or its command.
    entries.extend(
        app.keys
            .iter()
            .map(|(c, key)| (c.to_string(), key.text().to_string())),
    );
    let key_width = entries
        .iter()
        .map(|(key, _)| key.width())
        .max()
        .unwrap_or(0);
    // One column at the left, ` -> `, and one column at the right.
    let text_width = width.saturating_sub(key_width + 6);
    entries
        .into_iter()
        .map(|(key, text)| {
            let key_pad = " ".repeat(key_width - key.width());
            let text = fit(&text, text_width);
            Line::from(vec![
                Span::styled(format!(" {key_pad}{key}"), key_style),
                Span::styled(format!(" -> {text}"), text_style),
            ])
        })
        .collect()
}

/// Draw the sidebar. `frame` is the spinner frame, `now` the unix time, `at`
/// the time of this frame.
pub fn draw(f: &mut Frame, app: &mut App, frame: usize, now: u64, at: Instant) {
    let area = f.area();
    f.buffer_mut().set_style(area, Style::default().bg(BG));
    let footer = footer_lines(app);
    let footer_height = footer
        .iter()
        .map(|l| {
            // Word wrap can need one line more than the width says.
            let lines = l.width().div_ceil(f.area().width.max(1) as usize).max(1);
            lines + usize::from(lines > 1)
        })
        .sum::<usize>() as u16;
    let [list, foot] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(footer_height.min(f.area().height / 2)),
    ])
    .areas(f.area());
    f.render_widget(Paragraph::new(footer).wrap(Wrap { trim: true }), foot);

    let hints = hint_lines(app, list.width as usize);
    let count = app.agents().len();
    let message = if app.snapshot.is_none() {
        Some("no daemon")
    } else if count == 0 {
        Some("no agents\npress a for a new agent")
    } else {
        None
    };
    let mut lines: Vec<Line> = Vec::new();
    if let Some(message) = message {
        app.visible = 0;
        let style = Style::default().fg(DIMMED);
        lines.extend(
            message
                .lines()
                .map(|l| Line::styled(l.to_string(), style).alignment(Alignment::Center)),
        );
        lines.push(Line::raw(""));
    } else {
        // Keep the cursor on the screen. One row above the first tile is
        // for a divider, the rows below the last tile for the hints.
        let rows = (list.height as usize).saturating_sub(1 + hints.len());
        let visible = (rows / TILE_PITCH).max(1);
        if app.cursor < app.offset {
            app.offset = app.cursor;
        } else if app.cursor >= app.offset + visible {
            app.offset = app.cursor + 1 - visible;
        }
        app.offset = app.offset.min(count.saturating_sub(visible));
        app.visible = visible;

        let on_view = app.on_view().cloned();
        let divider = || Line::styled("─".repeat(list.width as usize), Style::default().fg(BORDER));
        lines.push(divider());
        for (i, agent) in app
            .agents()
            .iter()
            .enumerate()
            .skip(app.offset)
            .take(visible)
        {
            let rows = tile(
                agent,
                on_view.as_ref() == Some(&agent.id),
                i == app.cursor,
                list.width as usize,
                icon_frame(app, agent, frame, now, at).unwrap_or(0),
                now,
            );
            lines.extend(rows);
            lines.push(divider());
        }
    }
    lines.extend(hints);
    // The position of the list in its area. A message is at the center.
    let height = (lines.len() as u16).min(list.height);
    let top = match app.align {
        _ if message.is_some() => (list.height - height) / 2,
        Align::Top => 0,
        Align::Middle => (list.height - height) / 2,
        Align::Bottom => list.height - height,
    };
    // The first tile is below the first divider.
    app.top = top + 1;
    let placed = Rect {
        y: list.y + top,
        height,
        ..list
    };
    f.render_widget(Paragraph::new(lines), placed);

    // The overlay is on the last rows of the list area, above its text. The
    // warnings in the footer stay in view.
    if let Some(line) = confirm_line(app) {
        let rows = line.width().div_ceil(list.width.max(1) as usize).max(1);
        let height = ((rows + usize::from(rows > 1)) as u16).min(list.height);
        let over = Rect {
            y: list.y + list.height - height,
            height,
            ..list
        };
        f.render_widget(Clear, over);
        f.render_widget(
            Paragraph::new(line)
                .style(Style::default().bg(BG))
                .wrap(Wrap { trim: true }),
            over,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::app::tests::{agent, snapshot};
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn render(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| draw(f, app, 2, 1000, Instant::now()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn a_waiting_icon_hops_until_the_user_saw_it() {
        let app = App::default();
        let mut agent = agent("app", Some(Status::Waiting), 0);
        let top = |frame| {
            tile(&agent, false, false, 32, frame, 1000)[0].spans[1]
                .content
                .to_string()
        };
        let steps: Vec<String> = (0..13).map(top).collect();
        let (rest, up, high) = ("⣠⠤⣄", "⠴⠒⣦", "⠚⢉⡷");
        assert_eq!(steps[..5], [rest, up, high, up, rest]);
        assert!(steps[5..12].iter().all(|s| s == rest));
        assert_eq!(steps[13 - 1], rest);
        assert_eq!(top(14), high);
        let at = Instant::now();
        assert_eq!(icon_frame(&app, &agent, 14, 1000, at), Some(14));
        agent.seen = true;
        assert_eq!(icon_frame(&app, &agent, 14, 1000, at), None);
    }

    #[test]
    fn a_done_icon_hops_for_10_seconds_or_until_the_user_saw_it() {
        let app = App::default();
        let mut agent = agent("app", Some(Status::Done), 1000);
        let at = Instant::now();
        assert_eq!(icon_frame(&app, &agent, 2, 1000, at), Some(2));
        assert_eq!(icon_frame(&app, &agent, 2, 1009, at), Some(2));
        assert_eq!(icon_frame(&app, &agent, 2, 1010, at), None);
        agent.seen = true;
        assert_eq!(icon_frame(&app, &agent, 2, 1000, at), None);
        let high = tile(&agent, false, false, 32, 2, 1000)[0].spans[1]
            .content
            .to_string();
        assert_eq!(high, "\u{2800}⢠⡟");
    }

    #[test]
    fn the_icon_of_the_agent_on_view_hops_3_times_for_a_new_status() {
        let mut app = App::default();
        let start = Instant::now();
        let on_view = |status, ts, seen| {
            let mut agent = agent("app", status, ts);
            agent.seen = seen;
            let mut snapshot = snapshot(vec![agent.clone()]);
            snapshot.on_view = Some(agent.id.clone());
            (agent, Some(snapshot))
        };
        let (working, msg) = on_view(Some(Status::Working), 900, false);
        app.set_snapshot(msg, start);
        assert_eq!(icon_frame(&app, &working, 7, 1000, start), Some(7));
        // The status changes while the agent is on view. The daemon sets
        // "seen" for the agent on view.
        let (done, msg) = on_view(Some(Status::Done), 1000, true);
        app.set_snapshot(msg, start);
        let after = |frames: u32| start + SPIN * frames;
        // The frames start at the time of the status.
        assert_eq!(icon_frame(&app, &done, 7, 1000, after(2)), Some(2));
        assert_eq!(icon_frame(&app, &done, 7, 1003, after(35)), Some(35));
        assert_eq!(icon_frame(&app, &done, 7, 1003, after(36)), None);
        assert!(animates(&app, 1003, after(35)));
        assert!(!animates(&app, 1003, after(36)));
        // A different agent comes on view, then this agent again: no hop.
        let mut away = snapshot(vec![done.clone()]);
        away.on_view = None;
        app.set_snapshot(Some(away), start);
        let (done, msg) = on_view(Some(Status::Done), 1000, true);
        app.set_snapshot(msg, start);
        assert_eq!(icon_frame(&app, &done, 7, 1000, after(2)), None);
    }

    #[test]
    fn a_paused_agent_has_the_pause_icon_in_purple() {
        let agent = agent("app", Some(Status::Paused), 0);
        let lines = tile(&agent, false, false, 32, 0, 1000);
        let icons: Vec<&str> = lines.iter().map(|l| l.spans[1].content.as_ref()).collect();
        assert_eq!(icons, ["⣠\u{2800}⣄", "⣿\u{2800}⣿", "⠙\u{2800}⠋"]);
        for line in &lines {
            assert_eq!(line.spans[0].style.fg, Some(theme::PURPLE));
            assert_eq!(line.spans[1].style.fg, Some(theme::PURPLE));
        }
    }

    #[test]
    fn git_stats_drop_parts_that_do_not_fit() {
        let mut status = GitStatus {
            is_dirty: true,
            is_rebasing: true,
            lines_added: 12,
            lines_removed: 3,
            uncommitted_added: 5,
            uncommitted_removed: 1,
            ..Default::default()
        };
        assert_eq!(text(&git_stats(&status, 40)), "R +12 -3 * +5 -1");
        assert_eq!(text(&git_stats(&status, 10)), "R * +5 -1");
        assert_eq!(text(&git_stats(&status, 3)), "R");
        assert_eq!(text(&git_stats(&status, 0)), "");

        // All changes are uncommitted: one part only.
        status.is_rebasing = false;
        (status.lines_added, status.lines_removed) = (5, 1);
        assert_eq!(text(&git_stats(&status, 40)), "* +5 -1");
        // Untracked binary file: dirty with no lines.
        let dirty = GitStatus {
            is_dirty: true,
            ..Default::default()
        };
        assert_eq!(text(&git_stats(&dirty, 40)), "*");
        assert_eq!(text(&git_stats(&GitStatus::default(), 40)), "");
    }

    #[test]
    fn warnings_and_confirmation_are_in_the_footer() {
        let mut app = App::default();
        let mut snap = snapshot(vec![agent("app", None, 0)]);
        snap.warnings
            .push("session x has more than one pane".to_string());
        app.set_snapshot(Some(snap), Instant::now());
        app.mode = Mode::ConfirmStop(app.selected().unwrap().id.clone());
        let text = render(&mut app, 40, 12).join("\n");
        assert!(text.contains("! session x has more than one pane"));
        assert!(text.contains("kill claude · app? y/n"));
        app.mode = Mode::ConfirmRestart(app.selected().unwrap().id.clone());
        let text = render(&mut app, 40, 12).join("\n");
        assert!(text.contains("restart claude · app? y/n"));
    }

    #[test]
    fn a_long_list_scrolls_with_the_cursor() {
        let agents = (0..6).map(|i| agent(&format!("p{i}"), None, 0)).collect();
        let mut app = App::default();
        app.set_snapshot(Some(snapshot(agents)), Instant::now());
        app.cursor = 5;
        let rows = render(&mut app, 32, 10);
        assert_eq!(app.offset, 4);
        assert!(rows[1].contains("p4"));
        assert!(rows[5].contains("p5"));
    }

    #[test]
    fn the_list_has_the_position_of_the_config() {
        let mut app = App::default();
        app.set_snapshot(Some(snapshot(vec![agent("app", None, 0)])), Instant::now());
        // Six rows of the list in 11 rows: two empty rows above.
        render(&mut app, 32, 11);
        assert_eq!(app.top, 3);
        assert!(app.click(2, Instant::now()).is_none(), "above the list");
        assert!(app.click(4, Instant::now()).is_some());

        app.align = Align::Top;
        render(&mut app, 32, 11);
        assert_eq!(app.top, 1);
        app.align = Align::Bottom;
        render(&mut app, 32, 11);
        assert_eq!(app.top, 6);
    }

    #[test]
    fn the_help_is_below_the_list() {
        let mut app = App::default();
        app.keys.insert(
            'g',
            crate::config::Key {
                command: "lazygit".to_string(),
                label: None,
            },
        );
        app.keys.insert(
            'y',
            crate::config::Key {
                command: "yazi --flag".to_string(),
                label: Some("files".to_string()),
            },
        );
        app.set_snapshot(Some(snapshot(vec![agent("app", None, 0)])), Instant::now());
        app.align = Align::Top;
        app.mode = Mode::Help;
        let rows = render(&mut app, 32, 20);
        assert!(rows.iter().any(|r| r.contains("l -> Focus")));
        assert!(rows.iter().any(|r| r.contains("g -> lazygit")));
        assert!(rows.iter().any(|r| r.contains("y -> files")));
        assert!(!rows.join("\n").contains("yazi"));
        assert!(!rows.join("\n").contains("keybinds"));
        // With no help, the key of the help is at the center.
        app.mode = Mode::Normal;
        let rows = render(&mut app, 32, 20);
        let hint = format!("{}? -> keybinds", " ".repeat(10));
        assert!(rows.iter().any(|r| r.trim_end() == hint), "{rows:?}");
        app.mode = Mode::Help;
        // A configured key replaces the built-in key.
        app.keys.insert('l', app.keys[&'g'].clone());
        let text = render(&mut app, 32, 20).join("\n");
        assert!(text.contains("l -> lazygit") && !text.contains("Focus"));
        // No agent: the help is below the message.
        app.set_snapshot(Some(snapshot(vec![])), Instant::now());
        app.mode = Mode::Help;
        let text = render(&mut app, 32, 20).join("\n");
        assert!(text.contains("no agents") && text.contains("-> Agent picker"));
    }

    #[test]
    fn fit_and_elapsed() {
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("abc", 4), "abc");
        assert_eq!(elapsed(0, 100), "");
        assert_eq!(elapsed(95, 100), "0:05");
        assert_eq!(elapsed(100, 100 + 754), "12:34");
        assert_eq!(elapsed(100, 100 + 7200), "2h");
        assert_eq!(elapsed(100, 100 + 3 * 86400), "3d");
    }
}
