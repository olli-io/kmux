//! Wire types, socket paths and the client side of the socket protocol.

pub mod client;
pub mod frame;

pub use client::{Conn, call};

use crate::domain::{Agent, AgentId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 4;

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error(transparent)]
    Frame(#[from] frame::FrameError),
    #[error("invalid message: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cannot connect to the daemon: {0}")]
    Connect(std::io::Error),
    #[error("cannot start the daemon: {0}")]
    Start(String),
    #[error("the daemon has a different version")]
    Restart,
    #[error("{0}")]
    Daemon(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// The daemon sends a snapshot now and after each change.
    Subscribe,
    /// Put an agent in the slot: one of `agent`, `next`, `prev`.
    Show {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        next: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        prev: bool,
        /// Make the slot the active pane.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        focus: bool,
    },
    /// Show no agent in the slot. With `agent`: only if that agent is on view.
    Hide {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentId>,
    },
    Kill {
        agent: AgentId,
    },
    /// A tmux event occurred.
    Notify,
    /// Show the picker in the slot. With `close`: remove it and put the
    /// agent that was on view back.
    Picker {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        close: bool,
    },
    /// Detach the clients of the UI session.
    Detach,
    /// `kmux slot`: this connection is the slot, in the terminal `tty`. The
    /// daemon sends snapshots, and `attach` when the terminal must show a
    /// session. The registration ends with the connection.
    Slot {
        tty: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kitty: Option<KittyWindow>,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error {
        message: String,
        /// The daemon has a different version: the client must restart it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        restart: bool,
    },
    Snapshot(SnapshotMsg),
    /// To `kmux slot`: attach a tmux client to this session.
    Attach {
        session: String,
    },
}

/// A kitty window, for `kitty @ focus-window`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KittyWindow {
    /// `$KITTY_LISTEN_ON`.
    pub listen_on: String,
    /// `$KITTY_WINDOW_ID`.
    pub window_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMsg {
    pub rev: u64,
    pub on_view: Option<AgentId>,
    pub warnings: Vec<String>,
    pub agents: Vec<Agent>,
    /// The slot must show the picker.
    #[serde(default)]
    pub picker: bool,
}

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    v: u32,
    #[serde(flatten)]
    body: T,
}

pub fn encode<T: Serialize>(body: &T) -> Result<Vec<u8>, ProtoError> {
    Ok(serde_json::to_vec(&Envelope { v: VERSION, body })?)
}

/// Decode a message. A message with a different version gives `Restart`,
/// but for `shutdown`, which each version accepts.
pub fn decode_request(payload: &[u8]) -> Result<Request, ProtoError> {
    let value: serde_json::Value = serde_json::from_slice(payload)?;
    let version = value.get("v").and_then(|v| v.as_u64());
    let is_shutdown = value.get("type").and_then(|t| t.as_str()) == Some("shutdown");
    if version != Some(VERSION as u64) && !is_shutdown {
        return Err(ProtoError::Restart);
    }
    Ok(serde_json::from_value(value)?)
}

pub fn decode_response(payload: &[u8]) -> Result<Response, ProtoError> {
    let envelope: Envelope<Response> = serde_json::from_slice(payload)?;
    Ok(envelope.body)
}

/// `$XDG_RUNTIME_DIR/kmux`, or `/tmp/kmux-<uid>/run`.
pub fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("kmux"),
        None => PathBuf::from(format!("/tmp/kmux-{}/run", nix::unistd::getuid())),
    }
}

/// The instance id: a hash of the tmux socket path.
pub fn instance(tmux_socket: &Path) -> String {
    Sha256::digest(tmux_socket.as_os_str().as_encoded_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn socket_path(tmux_socket: &Path) -> PathBuf {
    runtime_dir().join(format!("{}.sock", instance(tmux_socket)))
}

pub fn lock_path(tmux_socket: &Path) -> PathBuf {
    runtime_dir().join(format!("{}.lock", instance(tmux_socket)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_wire_format() {
        let show = Request::Show {
            agent: Some(AgentId::parse("claude:/a").unwrap()),
            next: false,
            prev: false,
            focus: false,
        };
        let json = String::from_utf8(encode(&show).unwrap()).unwrap();
        assert_eq!(json, r#"{"v":4,"type":"show","agent":"claude:/a"}"#);
        assert_eq!(decode_request(json.as_bytes()).unwrap(), show);
        assert_eq!(
            decode_request(br#"{"v":4,"type":"show","next":true}"#).unwrap(),
            Request::Show {
                agent: None,
                next: true,
                prev: false,
                focus: false
            }
        );
        assert_eq!(
            decode_request(br#"{"v":4,"type":"subscribe"}"#).unwrap(),
            Request::Subscribe
        );
    }

    #[test]
    fn a_different_version_must_restart() {
        assert!(matches!(
            decode_request(br#"{"v":5,"type":"notify"}"#),
            Err(ProtoError::Restart)
        ));
        assert_eq!(
            decode_request(br#"{"v":5,"type":"shutdown"}"#).unwrap(),
            Request::Shutdown
        );
    }

    #[test]
    fn snapshot_wire_format() {
        let msg = Response::Snapshot(SnapshotMsg {
            rev: 42,
            ..Default::default()
        });
        let json = String::from_utf8(encode(&msg).unwrap()).unwrap();
        assert_eq!(
            json,
            r#"{"v":4,"type":"snapshot","rev":42,"on_view":null,"warnings":[],"agents":[],"picker":false}"#
        );
        assert_eq!(decode_response(json.as_bytes()).unwrap(), msg);
    }

    #[test]
    fn instance_is_stable() {
        let a = instance(Path::new("/tmp/tmux-1000/default"));
        assert_eq!(a.len(), 16);
        assert_eq!(a, instance(Path::new("/tmp/tmux-1000/default")));
        assert_ne!(a, instance(Path::new("/tmp/tmux-1000/other")));
    }
}
