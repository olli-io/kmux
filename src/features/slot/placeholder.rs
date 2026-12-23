//! `kmux _placeholder`: the text in the slot pane when no agent is on view.
//! With no agent, the slot pane shows the picker.

use crate::config::Config;
use crate::features::agents::popup::{self, Input};
use crate::proto::{
    self, ProtoError, Request, SnapshotMsg,
    client::{Update, can_exec_again, exec_again, subscribe_loop},
};
use crate::tmux::{RealTmux, Tmux};
use anyhow::{Context, Result};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event, KeyEvent, KeyEventKind},
    execute, queue,
    style::{Attribute, Print, SetAttribute},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::Write;
use std::sync::mpsc;
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

enum Msg {
    State(Option<SnapshotMsg>),
    /// The daemon has this protocol version, and this program is old.
    Version(u32),
    Key(KeyEvent),
    Redraw,
}

/// The time that the daemon gets to send the state after the picker.
pub(super) const STATE_WAIT: Duration = Duration::from_secs(2);

/// The slot shows the picker, not the text: the daemon has a request for
/// it, or no agent exists.
pub fn wants_picker(state: &Option<SnapshotMsg>) -> bool {
    state
        .as_ref()
        .is_some_and(|s| s.picker || (s.agents.is_empty() && s.on_view.is_none()))
}

/// The daemon has a request for the picker: `Esc` closes it.
pub(super) fn asked(state: &Option<SnapshotMsg>) -> bool {
    state.as_ref().is_some_and(|s| s.picker)
}

pub(super) fn enter(out: &mut impl Write) -> Result<()> {
    terminal::enable_raw_mode()?;
    execute!(out, EnterAlternateScreen, Hide)?;
    Ok(())
}

pub(super) fn leave(out: &mut impl Write) {
    let _ = execute!(out, Show, LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
}

/// The lines to show: a bold first line, then plain lines. `terminal`: the
/// text is for `kmux slot`, which shows it only with no agent on view.
pub fn text(state: &Option<SnapshotMsg>, terminal: bool) -> Vec<String> {
    if state.is_none() {
        return vec![
            "no daemon".to_string(),
            "Run `kmux` to start it.".to_string(),
        ];
    }
    // The one slot pane is in the UI window, but when an agent is on view:
    // then it has the place of that agent in its home session.
    if state.as_ref().is_some_and(|s| s.on_view.is_some()) && !terminal {
        return vec![
            "This agent is in the kmux window".to_string(),
            "`kmux attach` brings it to this terminal.".to_string(),
        ];
    }
    vec![
        "No agent on view".to_string(),
        "Select an agent in the sidebar.".to_string(),
        "Press a in the sidebar for a new agent.".to_string(),
    ]
}

pub(super) fn draw(out: &mut impl Write, lines: &[String]) -> Result<()> {
    let (cols, rows) = terminal::size()?;
    queue!(out, Clear(ClearType::All))?;
    let top = rows.saturating_sub(lines.len() as u16) / 2;
    for (i, line) in lines.iter().enumerate() {
        let x = cols.saturating_sub(line.width() as u16) / 2;
        queue!(out, MoveTo(x, top + i as u16))?;
        if i == 0 {
            queue!(
                out,
                SetAttribute(Attribute::Bold),
                Print(line),
                SetAttribute(Attribute::Reset)
            )?;
        } else {
            queue!(
                out,
                SetAttribute(Attribute::Dim),
                Print(line),
                SetAttribute(Attribute::Reset)
            )?;
        }
    }
    out.flush()?;
    Ok(())
}

pub fn run(tmux: &RealTmux, config: &Config) -> Result<()> {
    let (tx, rx) = mpsc::channel();

    let socket = tmux.socket().to_path_buf();
    let state_tx = tx.clone();
    std::thread::spawn(move || {
        subscribe_loop(&socket, &Request::Subscribe, |update| {
            let msg = match update {
                Update::Snapshot(snapshot) => Msg::State(Some(snapshot)),
                Update::Lost => Msg::State(None),
                Update::Version(version) => Msg::Version(version),
                Update::Attach(_) => return true,
            };
            state_tx.send(msg).is_ok()
        });
    });
    // Read the terminal: a resize draws again, the keys are for the picker.
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            let msg = match event {
                Event::Resize(..) => Msg::Redraw,
                Event::Key(key) if key.kind == KeyEventKind::Press => Msg::Key(key),
                _ => continue,
            };
            if tx.send(msg).is_err() {
                break;
            }
        }
    });

    let mut out = std::io::stdout();
    enter(&mut out)?;
    let mut state = None;
    let mut error: Option<String> = None;
    let mut shown: Option<Vec<String>> = None;
    // `Some`: the version of a daemon that is newer than this program.
    let result = (|| -> Result<Option<u32>> {
        loop {
            if wants_picker(&state) {
                leave(&mut out);
                // The keys must go to the picker.
                if let Ok(pane) = std::env::var("TMUX_PANE") {
                    let _ = tmux.exec(&["select-pane".to_string(), "-t".to_string(), pane]);
                }
                let mut closed = false;
                let done = popup::run_with(tmux, config, true, None, |tick| {
                    loop {
                        let Some(msg) = popup::recv(&rx, tick)? else {
                            return Ok(Input::Redraw);
                        };
                        match msg {
                            Msg::Key(key) => return Ok(Input::Key(key)),
                            Msg::Redraw => return Ok(Input::Redraw),
                            // It comes again. The lost connection before
                            // it closes the picker.
                            Msg::Version(_) => {}
                            Msg::State(new) => {
                                state = new;
                                if !wants_picker(&state) {
                                    closed = true;
                                    return Ok(Input::Close);
                                }
                            }
                        }
                    }
                });
                enter(&mut out)?;
                shown = None;
                let started = done.as_ref().is_ok_and(|done| *done);
                // `Esc`: the daemon puts the agent back.
                let cancelled = done.is_ok() && !started && !closed && asked(&state);
                if cancelled {
                    proto::call(tmux.socket(), &Request::Picker { close: true })?;
                }
                // The daemon sends the state with the agent, or with no picker.
                while (started && wants_picker(&state)) || (cancelled && asked(&state)) {
                    match rx.recv_timeout(STATE_WAIT) {
                        Ok(Msg::State(new)) => state = new,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                done?;
                continue;
            }
            let lines = match &error {
                Some(e) => vec!["error".to_string(), e.clone()],
                None => text(&state, false),
            };
            if shown.as_ref() != Some(&lines) {
                draw(&mut out, &lines)?;
                shown = Some(lines);
            }
            match rx.recv() {
                Ok(Msg::State(new)) => {
                    error = None;
                    state = new;
                }
                Ok(Msg::Version(version)) if can_exec_again(version) => return Ok(Some(version)),
                Ok(Msg::Version(version)) => {
                    error = Some(ProtoError::Version(version).to_string());
                }
                Ok(Msg::Redraw) => shown = None,
                Ok(Msg::Key(_)) => {}
                Err(_) => return Ok(None),
            }
        }
    })();
    leave(&mut out);
    match result? {
        Some(version) => Err(exec_again(version)).context("cannot start kmux again"),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_is_for_no_agent() {
        assert!(!wants_picker(&None), "no daemon");
        let mut state = SnapshotMsg::default();
        assert!(wants_picker(&Some(state.clone())));
        state.on_view = crate::domain::AgentId::parse("pi:/a").ok();
        assert!(!wants_picker(&Some(state.clone())));
        state.picker = true;
        assert!(wants_picker(&Some(state)), "a request of the daemon");
    }
}
