//! `kmux _sidebar`: draws each snapshot of the daemon. It makes no tmux
//! calls and reads no files. It starts a process only for a key of
//! `sidebar.keys` and to replace an old daemon.

pub mod app;
pub mod client;
pub mod keymap;
pub mod ui;

use crate::domain::now_secs;
use crate::proto::{ProtoError, client as proto_client};
use anyhow::{Context, Result};
use app::App;
use client::Event;
use crossterm::event::{
    DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
    Event as TermEvent,
};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

pub(super) const SPIN: Duration = Duration::from_millis(100);
/// The elapsed times are drawn again after this time: they show seconds.
const CLOCK: Duration = Duration::from_secs(1);

pub fn run(tmux_socket: &Path, config: crate::config::Sidebar) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    client::subscribe(tmux_socket, tx.clone());
    client::input(tx.clone());

    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), EnableMouseCapture, EnableFocusChange);
    let start = Instant::now();
    let mut app = App::default();
    app.align = config.align;
    app.keys = config.keys;

    // `Some`: the version of a daemon that is newer than this program.
    let result = (|| -> Result<Option<u32>> {
        loop {
            let frame = (start.elapsed().as_millis() / SPIN.as_millis()) as usize;
            // One time for the frame and for the timer: an icon that hops
            // gets its frame at rest before the timer becomes slow.
            let secs = now_secs();
            let now = Instant::now();
            terminal.draw(|f| ui::draw(f, &mut app, frame, secs, now))?;

            // The animation timers run only while an agent needs them.
            let mut timeout = if ui::animates(&app, secs, now) {
                SPIN
            } else {
                CLOCK
            };
            if let Some(until) = app.frozen_until(now) {
                timeout = timeout.min(until - now);
            }
            let request = match rx.recv_timeout(timeout) {
                Ok(Event::Snapshot(snapshot)) => {
                    app.set_snapshot(snapshot, Instant::now());
                    None
                }
                Ok(Event::Version(version)) => {
                    if proto_client::can_exec_again(version) {
                        return Ok(Some(version));
                    }
                    app.set_snapshot(None, Instant::now());
                    app.message = Some(ProtoError::Version(version).to_string());
                    None
                }
                Ok(Event::Failed(message)) => {
                    app.message = Some(message);
                    None
                }
                Ok(Event::Input(TermEvent::Key(key))) => match app.command(key) {
                    Some((command, dir, pane)) => {
                        app.message = None;
                        client::run(command, dir, pane, tx.clone());
                        None
                    }
                    None => app.key(key, Instant::now()),
                },
                Ok(Event::Input(TermEvent::Mouse(mouse))) => app.click(mouse.row, Instant::now()),
                Ok(Event::Input(TermEvent::FocusGained)) => {
                    app.focus_changed(true);
                    None
                }
                Ok(Event::Input(TermEvent::FocusLost)) => {
                    app.focus_changed(false);
                    None
                }
                Ok(Event::Input(_)) => None,
                Ok(Event::InputFailed(e)) => return Err(e).context("cannot read the terminal"),
                Err(RecvTimeoutError::Timeout) => {
                    app.reorder(Instant::now());
                    None
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            };
            if let Some(request) = request {
                client::send(tmux_socket.to_path_buf(), request, tx.clone());
            }
        }
    })();

    let _ = crossterm::execute!(std::io::stdout(), DisableFocusChange, DisableMouseCapture);
    ratatui::restore();
    match result? {
        Some(version) => Err(proto_client::exec_again(version)).context("cannot start kmux again"),
        None => Ok(()),
    }
}
