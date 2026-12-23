//! The client side of the socket: connect, start the daemon, send a request.

use super::frame::{read_frame, write_frame};
use super::{ProtoError, Request, Response, SnapshotMsg, decode_response, encode, socket_path};
use crate::domain::TMUX_SOCKET_ENV;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The exit status of `kmux _daemon` when there is no tmux server.
pub const NO_SERVER_STATUS: u8 = 3;

pub struct Conn {
    stream: UnixStream,
}

impl Conn {
    /// Connect to the daemon of a tmux server. This does not start the daemon.
    pub fn connect(tmux_socket: &Path) -> Result<Self, ProtoError> {
        let stream = UnixStream::connect(socket_path(tmux_socket)).map_err(ProtoError::Connect)?;
        Ok(Conn { stream })
    }

    pub fn send(&mut self, request: &Request) -> Result<(), ProtoError> {
        write_frame(&mut self.stream, &encode(request)?)?;
        Ok(())
    }

    pub fn recv(&mut self) -> Result<Response, ProtoError> {
        decode_response(&read_frame(&mut self.stream)?)
    }

    /// Send a request and wait for `ok` or `error`.
    pub fn request(&mut self, request: &Request) -> Result<(), ProtoError> {
        self.send(request)?;
        loop {
            match self.recv()? {
                Response::Ok => return Ok(()),
                Response::Error { restart: true, .. } => return Err(ProtoError::Restart),
                Response::Error { message, .. } => return Err(ProtoError::Daemon(message)),
                Response::Snapshot(_) | Response::Attach { .. } => {}
            }
        }
    }

    /// Subscribe and return the first snapshot.
    pub fn subscribe(&mut self) -> Result<SnapshotMsg, ProtoError> {
        self.send(&Request::Subscribe)?;
        self.next_snapshot()
    }

    pub fn next_snapshot(&mut self) -> Result<SnapshotMsg, ProtoError> {
        loop {
            match self.recv()? {
                Response::Snapshot(snapshot) => return Ok(snapshot),
                Response::Error { restart: true, .. } => return Err(ProtoError::Restart),
                Response::Error { message, .. } => return Err(ProtoError::Daemon(message)),
                Response::Ok | Response::Attach { .. } => {}
            }
        }
    }
}

fn spawn_daemon(tmux_socket: &Path) -> Result<Child, ProtoError> {
    let exe = crate::domain::self_exe().map_err(|e| ProtoError::Start(e.to_string()))?;
    Command::new(exe)
        .arg("_daemon")
        .env(TMUX_SOCKET_ENV, tmux_socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ProtoError::Start(e.to_string()))
}

/// Wait until the socket accepts a connection, or the new daemon fails.
fn wait_for_daemon(tmux_socket: &Path, child: &mut Child) -> Result<Conn, ProtoError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match Conn::connect(tmux_socket) {
            Ok(conn) => return Ok(conn),
            Err(e) if Instant::now() >= deadline => {
                return Err(ProtoError::Start(format!("no socket after 5 s ({e})")));
            }
            Err(_) => {}
        }
        // With exit status 0, a different daemon has the lock: its socket
        // comes.
        if let Ok(Some(status)) = child.try_wait()
            && !status.success()
        {
            if status.code() == Some(NO_SERVER_STATUS.into()) {
                return Err(ProtoError::NoServer);
            }
            return Err(ProtoError::Start(format!("{status}, see daemon.log")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Connect to the daemon. Start it if it does not run.
pub fn connect_or_start(tmux_socket: &Path) -> Result<Conn, ProtoError> {
    if let Ok(conn) = Conn::connect(tmux_socket) {
        return Ok(conn);
    }
    let mut child = spawn_daemon(tmux_socket)?;
    let conn = wait_for_daemon(tmux_socket, &mut child);
    // The daemon is a session leader of its own. Reap it if it stops early
    // (a different daemon has the lock).
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    conn
}

/// Stop the daemon and wait until its socket is gone. Returns false if no
/// daemon runs.
pub fn stop(tmux_socket: &Path) -> Result<bool, ProtoError> {
    let Ok(mut conn) = Conn::connect(tmux_socket) else {
        return Ok(false);
    };
    conn.send(&Request::Shutdown)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if Conn::connect(tmux_socket).is_err() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(ProtoError::Daemon("the daemon did not stop".to_string()))
}

/// Start the daemon if necessary and send one request. A daemon with a
/// different version is restarted one time.
pub fn call(tmux_socket: &Path, request: &Request) -> Result<(), ProtoError> {
    match connect_or_start(tmux_socket)?.request(request) {
        Err(ProtoError::Restart) => {
            stop(tmux_socket)?;
            connect_or_start(tmux_socket)?.request(request)
        }
        other => other,
    }
}

/// Subscribe and call `on_event` for each snapshot, and with `None` when the
/// connection drops. Connect again with backoff. This does not start the
/// daemon. Returns when `on_event` returns false.
pub fn subscribe_loop(tmux_socket: &Path, mut on_event: impl FnMut(Option<SnapshotMsg>) -> bool) {
    const MIN: Duration = Duration::from_millis(100);
    const MAX: Duration = Duration::from_secs(2);
    let mut backoff = MIN;
    loop {
        if let Ok(mut conn) = Conn::connect(tmux_socket)
            && conn.send(&Request::Subscribe).is_ok()
        {
            while let Ok(snapshot) = conn.next_snapshot() {
                backoff = MIN;
                if !on_event(Some(snapshot)) {
                    return;
                }
            }
        }
        if !on_event(None) {
            return;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(MAX);
    }
}
