//! The client side of the socket: connect, start the daemon, send a request.

use super::frame::{read_frame, write_frame};
use super::{
    ProtoError, Request, Response, SnapshotMsg, VERSION, decode_response, encode, socket_path,
};
use crate::domain::TMUX_SOCKET_ENV;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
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
                Response::Error { message, .. } => return Err(ProtoError::Daemon(message)),
                Response::Snapshot(_) | Response::Attach { .. } => {}
            }
        }
    }

    /// Stop the daemon of this connection and start the installed one. Only
    /// that daemon gets the request: a different client can have started the
    /// new daemon already.
    fn replace_daemon(mut self, tmux_socket: &Path) -> Result<Conn, ProtoError> {
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(5)));
        // The connection closes when the process of the daemon stops.
        if self.send(&Request::Shutdown).is_ok() {
            while read_frame(&mut self.stream).is_ok() {}
        }
        connect_or_start(tmux_socket)
    }

    /// Subscribe and return the first snapshot.
    pub fn subscribe(&mut self) -> Result<SnapshotMsg, ProtoError> {
        self.send(&Request::Subscribe)?;
        self.next_snapshot()
    }

    fn next_snapshot(&mut self) -> Result<SnapshotMsg, ProtoError> {
        loop {
            match self.recv()? {
                Response::Snapshot(snapshot) => return Ok(snapshot),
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

/// Start the daemon if necessary and use a connection to it. A daemon with a
/// different version is restarted one time.
pub fn with_daemon<T>(
    tmux_socket: &Path,
    work: impl Fn(&mut Conn) -> Result<T, ProtoError>,
) -> Result<T, ProtoError> {
    let mut conn = connect_or_start(tmux_socket)?;
    match work(&mut conn) {
        Err(ProtoError::Version(_)) => work(&mut conn.replace_daemon(tmux_socket)?),
        other => other,
    }
}

/// `with_daemon` for one request.
pub fn call(tmux_socket: &Path, request: &Request) -> Result<(), ProtoError> {
    with_daemon(tmux_socket, |conn| conn.request(request))
}

/// What `subscribe_loop` reports.
pub enum Update {
    Snapshot(SnapshotMsg),
    /// To `kmux slot`: the pane that its tmux client must show.
    Attach(String),
    /// The connection dropped.
    Lost,
    /// The daemon has this protocol version, and this program is the old
    /// side: see `can_exec_again`.
    Version(u32),
}

/// Send `request` (`subscribe` or `slot`) and call `on_update` for each
/// message. Connect again with backoff. This starts the daemon only to
/// replace an old one. Returns when `on_update` returns false.
pub fn subscribe_loop(
    tmux_socket: &Path,
    request: &Request,
    mut on_update: impl FnMut(Update) -> bool,
) {
    const MIN: Duration = Duration::from_millis(100);
    const MAX: Duration = Duration::from_secs(2);
    let mut backoff = MIN;
    let mut replaced = false;
    loop {
        let mut end = Update::Lost;
        if let Ok(mut conn) = Conn::connect(tmux_socket)
            && conn.send(request).is_ok()
        {
            loop {
                let update = match conn.recv() {
                    Ok(Response::Snapshot(snapshot)) => Update::Snapshot(snapshot),
                    Ok(Response::Attach { session }) => Update::Attach(session),
                    Ok(Response::Ok | Response::Error { .. }) => continue,
                    // One time: after a downgrade, the installed daemon is
                    // older than this process.
                    Err(ProtoError::Version(version)) if version < VERSION && !replaced => {
                        replaced = true;
                        let _ = conn.replace_daemon(tmux_socket);
                        break;
                    }
                    Err(ProtoError::Version(version)) => {
                        end = Update::Version(version);
                        break;
                    }
                    Err(_) => break,
                };
                backoff = MIN;
                if !on_update(update) {
                    return;
                }
            }
        }
        if !on_update(end) {
            return;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(MAX);
    }
}

/// The daemon version for which this process was started again.
const EXEC_ENV: &str = "KMUX_EXEC_FOR";

/// This process can become the installed program, which has the version of the
/// daemon. One time for each daemon version: if the installed program is also
/// different, a second try would be the start of a loop.
pub fn can_exec_again(daemon: u32) -> bool {
    std::env::var(EXEC_ENV).ok() != Some(daemon.to_string())
}

/// Replace this process with the installed program, with the same arguments.
/// The caller restores the terminal first. Returns only if this fails.
pub fn exec_again(daemon: u32) -> std::io::Error {
    match crate::domain::self_exe() {
        Ok(exe) => Command::new(exe)
            .args(std::env::args_os().skip(1))
            .env(EXEC_ENV, daemon.to_string())
            .exec(),
        Err(e) => e,
    }
}
