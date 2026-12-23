//! `kmux slot`: the slot in a terminal of its own (a kitty split), not in
//! a pane of the UI window. The agent then has one tmux layer, not two.
//!
//! The program registers its terminal with the daemon. The daemon moves the
//! tmux client of that terminal with `switch-client`. When the terminal has
//! no client, the daemon sends `attach` and this program starts one. Without
//! a client, the terminal shows the placeholder text, or the picker when
//! no agent exists.

use super::placeholder::{STATE_WAIT, asked, draw, enter, leave, text, wants_picker};
use crate::config::Config;
use crate::features::agents::popup::{self, Input as PickerInput};
use crate::features::kitty;
use crate::proto::{Conn, KittyWindow, Request, Response, SnapshotMsg};
use crate::tmux::{RealTmux, inside};
use anyhow::{Context, Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum Msg {
    State(Option<SnapshotMsg>),
    Attach(String),
    Key(KeyEvent),
    Redraw,
    Quit,
}

/// The terminal input goes to this program only while no tmux client runs.
#[derive(Default)]
struct Input {
    paused: AtomicBool,
    reading: Mutex<()>,
}

/// Register with the daemon and read its messages. Connect again with
/// backoff: a new daemon does not know this terminal.
fn connection(socket: &Path, request: &Request, tx: &Sender<Msg>) {
    const MIN: Duration = Duration::from_millis(100);
    const MAX: Duration = Duration::from_secs(2);
    let mut backoff = MIN;
    loop {
        if let Ok(mut conn) = Conn::connect(socket)
            && conn.send(request).is_ok()
        {
            while let Ok(response) = conn.recv() {
                backoff = MIN;
                let msg = match response {
                    Response::Snapshot(snapshot) => Msg::State(Some(snapshot)),
                    Response::Attach { session } => Msg::Attach(session),
                    Response::Ok | Response::Error { .. } => continue,
                };
                if tx.send(msg).is_err() {
                    return;
                }
            }
        }
        if tx.send(Msg::State(None)).is_err() {
            return;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(MAX);
    }
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Read the terminal: the keys, and a resize draws again.
fn input(input: &Input, tx: &Sender<Msg>) {
    const POLL: Duration = Duration::from_millis(50);
    loop {
        if input.paused.load(Ordering::SeqCst) {
            std::thread::sleep(POLL);
            continue;
        }
        let msg = {
            let _reading = input.reading.lock().unwrap_or_else(|e| e.into_inner());
            match event::poll(POLL) {
                Ok(false) => continue,
                Ok(true) => match event::read() {
                    Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => Msg::Key(key),
                    Ok(Event::Resize(..)) => Msg::Redraw,
                    Ok(_) => continue,
                    Err(_) => Msg::Quit,
                },
                Err(_) => Msg::Quit,
            }
        };
        let quit = matches!(msg, Msg::Quit);
        if tx.send(msg).is_err() || quit {
            return;
        }
    }
}

/// The picker in this terminal. Returns the message that stopped it, if
/// one did. `Ctrl+c` stops the program.
fn pick(
    tmux: &RealTmux,
    config: &Config,
    rx: &Receiver<Msg>,
    state: &mut Option<SnapshotMsg>,
) -> Result<Option<Msg>> {
    let mut stop = None;
    let mut closed = false;
    // The daemon waits for the client of this terminal: do not wait for
    // the daemon.
    let done = popup::run_with(tmux, config, true, true, || {
        loop {
            match rx.recv()? {
                Msg::Key(key) if is_ctrl_c(&key) => stop = Some(Msg::Quit),
                Msg::Key(key) => return Ok(PickerInput::Key(key)),
                Msg::Redraw => return Ok(PickerInput::Redraw),
                Msg::State(new) => {
                    *state = new;
                    if wants_picker(state) {
                        continue;
                    }
                }
                msg @ (Msg::Attach(_) | Msg::Quit) => stop = Some(msg),
            }
            closed = true;
            return Ok(PickerInput::Close);
        }
    })?;
    // `Esc`: the daemon puts the agent back. It waits for the client of
    // this terminal: do not wait for the daemon.
    let cancelled = !done && !closed && asked(state);
    if cancelled {
        let socket = tmux.socket().to_path_buf();
        std::thread::spawn(move || {
            let _ = crate::proto::call(&socket, &Request::Picker { close: true });
        });
    }
    // The daemon sends `attach`, or the state with no picker. An old state
    // can come before it.
    let deadline = Instant::now() + STATE_WAIT;
    while stop.is_none() && ((done && wants_picker(state)) || (cancelled && asked(state))) {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Msg::State(new)) => *state = new,
            Ok(Msg::Key(key)) if is_ctrl_c(&key) => stop = Some(Msg::Quit),
            Ok(Msg::Key(_) | Msg::Redraw) => {}
            Ok(msg @ (Msg::Attach(_) | Msg::Quit)) => stop = Some(msg),
            Err(_) => break,
        }
    }
    Ok(stop)
}

pub fn run(tmux: &RealTmux, config: &Config, kitty: Option<KittyWindow>) -> Result<()> {
    if inside(tmux.socket()) {
        bail!("`kmux slot` is for a terminal that is not in this tmux server");
    }
    let tty = nix::unistd::ttyname(std::io::stdin())
        .context("the standard input is not a terminal")?
        .display()
        .to_string();
    let request = Request::Slot {
        tty,
        kitty: kitty.clone(),
    };

    let (tx, rx) = mpsc::channel();
    let socket = tmux.socket().to_path_buf();
    let conn_tx = tx.clone();
    std::thread::spawn(move || connection(&socket, &request, &conn_tx));
    let keys = Arc::new(Input::default());
    let reader = Arc::clone(&keys);
    std::thread::spawn(move || input(&reader, &tx));

    let mut out = std::io::stdout();
    enter(&mut out)?;
    let mut state = None;
    let mut shown: Option<Vec<String>> = None;
    let result = (|| -> Result<()> {
        loop {
            // Read all messages before the terminal shows the state.
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) if wants_picker(&state) => {
                    leave(&mut out);
                    // The keys must go to the picker.
                    if let Some(window) = &kitty {
                        kitty::focus(window);
                    }
                    let stop = pick(tmux, config, &rx, &mut state);
                    enter(&mut out)?;
                    shown = None;
                    match stop? {
                        Some(msg) => msg,
                        None => continue,
                    }
                }
                Err(TryRecvError::Empty) => {
                    let lines = text(&state, true);
                    if shown.as_ref() != Some(&lines) {
                        draw(&mut out, &lines)?;
                        shown = Some(lines);
                    }
                    match rx.recv() {
                        Ok(msg) => msg,
                        Err(_) => break,
                    }
                }
            };
            match msg {
                Msg::Quit => break,
                Msg::Key(key) if key.code == KeyCode::Char('q') || is_ctrl_c(&key) => break,
                Msg::Key(_) => {}
                Msg::State(new) => state = new,
                Msg::Redraw => shown = None,
                Msg::Attach(pane) => {
                    // The tmux client has the terminal until it stops.
                    keys.paused.store(true, Ordering::SeqCst);
                    let reading = keys.reading.lock().unwrap_or_else(|e| e.into_inner());
                    leave(&mut out);
                    let status = tmux.attach(&pane);
                    enter(&mut out)?;
                    drop(reading);
                    keys.paused.store(false, Ordering::SeqCst);
                    status?;
                    shown = None;
                }
            }
        }
        Ok(())
    })();
    leave(&mut out);
    result
}
