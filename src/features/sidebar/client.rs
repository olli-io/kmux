//! The connection of the sidebar to the daemon. Worker threads send events to
//! the main thread.

use crate::proto::{
    Conn, Request, SnapshotMsg,
    client::{Update, subscribe_loop},
};
use crossterm::event::{Event as TermEvent, KeyEventKind, MouseButton, MouseEventKind};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::Sender;

pub enum Event {
    /// A snapshot, or `None` when the connection dropped.
    Snapshot(Option<SnapshotMsg>),
    /// The daemon has this protocol version, and this program is old.
    Version(u32),
    Input(TermEvent),
    /// The terminal cannot be read.
    InputFailed(std::io::Error),
    /// A request failed.
    Failed(String),
}

/// Subscribe to the daemon. Connect again with backoff.
pub fn subscribe(tmux_socket: &Path, tx: Sender<Event>) {
    let socket = tmux_socket.to_path_buf();
    std::thread::spawn(move || {
        subscribe_loop(&socket, &Request::Subscribe, |update| {
            let event = match update {
                Update::Snapshot(snapshot) => Event::Snapshot(Some(snapshot)),
                Update::Lost => Event::Snapshot(None),
                Update::Version(version) => Event::Version(version),
                Update::Attach(_) => return true,
            };
            tx.send(event).is_ok()
        });
    });
}

/// Send one request on a connection of its own. The sidebar does not start
/// the daemon.
pub fn send(tmux_socket: PathBuf, request: Request, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let result = Conn::connect(&tmux_socket).and_then(|mut conn| conn.request(&request));
        if let Err(e) = result {
            let _ = tx.send(Event::Failed(e.to_string()));
        }
    });
}

/// Run the command of a configured key in `sh`, in `dir`. The command also
/// gets the directory in `KMUX_DIR` and the pane id of the agent in
/// `KMUX_PANE`.
pub fn run(command: String, dir: PathBuf, pane: String, tx: Sender<Event>) {
    std::thread::spawn(move || {
        let status = std::process::Command::new("sh")
            .args(["-c", &command])
            .current_dir(&dir)
            .env("KMUX_DIR", &dir)
            .env("KMUX_PANE", &pane)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let failure = match status {
            Ok(status) if status.success() => return,
            Ok(status) => format!("`{command}`: {status}"),
            Err(e) => format!("`{command}`: {e}"),
        };
        let _ = tx.send(Event::Failed(failure));
    });
}

/// The sidebar uses this event. Each event draws the sidebar again, and the
/// mouse capture sends an event for each motion.
fn is_used(event: &TermEvent) -> bool {
    match event {
        TermEvent::Key(key) => key.kind == KeyEventKind::Press,
        TermEvent::Mouse(mouse) => mouse.kind == MouseEventKind::Down(MouseButton::Left),
        TermEvent::FocusGained | TermEvent::FocusLost | TermEvent::Resize(..) => true,
        TermEvent::Paste(_) => false,
    }
}

/// Read the terminal.
pub fn input(tx: Sender<Event>) {
    std::thread::spawn(move || {
        loop {
            let event = match crossterm::event::read() {
                Ok(event) => event,
                Err(e) => {
                    let _ = tx.send(Event::InputFailed(e));
                    return;
                }
            };
            if is_used(&event) && tx.send(Event::Input(event)).is_err() {
                return;
            }
        }
    });
}
