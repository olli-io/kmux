//! The unix socket: worker threads that only send messages to the main thread.

use crate::features::git::Statuses;
use crate::proto::{ProtoError, Request, decode_request, frame::read_frame};
use anyhow::{Context, Result};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;

pub enum Msg {
    /// A client connected. The main thread writes to this stream.
    Connected(u64, UnixStream),
    Request(u64, Request),
    /// The client has a different protocol version.
    WrongVersion(u64),
    Closed(u64),
    /// A status file changed.
    Status,
    /// The git worker has a new result.
    Git(Statuses),
    Shutdown,
}

/// Bind the socket with mode `0600`. The caller holds the daemon lock, thus
/// an old socket file has no owner.
pub fn bind(path: &Path) -> Result<UnixListener> {
    let _ = std::fs::remove_file(path);
    let listener =
        UnixListener::bind(path).with_context(|| format!("cannot bind {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn read_requests(id: u64, mut stream: UnixStream, tx: &Sender<Msg>) {
    while let Ok(payload) = read_frame(&mut stream) {
        let msg = match decode_request(&payload) {
            Ok(request) => Msg::Request(id, request),
            Err(ProtoError::Version(_)) => Msg::WrongVersion(id),
            Err(e) => {
                tracing::warn!("invalid request: {e}");
                break;
            }
        };
        if tx.send(msg).is_err() {
            return;
        }
    }
    let _ = tx.send(Msg::Closed(id));
}

/// Accept connections until the main thread is gone.
pub fn serve(listener: UnixListener, tx: Sender<Msg>) {
    std::thread::spawn(move || {
        for (id, stream) in (1u64..).zip(listener.incoming()) {
            let Ok(stream) = stream else { continue };
            // A client that does not read must not block the main thread.
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            let Ok(writer) = stream.try_clone() else {
                continue;
            };
            if tx.send(Msg::Connected(id, writer)).is_err() {
                return;
            }
            let tx = tx.clone();
            std::thread::spawn(move || read_requests(id, stream, &tx));
        }
    });
}
