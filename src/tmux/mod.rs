//! The only code that starts the `tmux` program.

pub mod command;
pub mod options;
pub mod snapshot;

pub use command::{Tag, TmuxCmd, apply, run, self_command};
pub use snapshot::{Pane, Role, Snapshot};

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

#[derive(Debug, thiserror::Error)]
pub enum TmuxError {
    #[error("no tmux server")]
    ServerGone,
    #[error("tmux: {0}")]
    Failed(String),
    #[error("cannot run tmux: {0}")]
    Io(#[from] std::io::Error),
}

pub trait Tmux {
    /// Run one tmux invocation and return its standard output.
    fn exec(&self, argv: &[String]) -> Result<String, TmuxError>;
}

#[derive(Clone)]
pub struct RealTmux {
    socket: PathBuf,
}

/// The tmux socket: `$KMUX_TMUX_SOCKET`, then `$TMUX`, then the default.
pub fn socket_from_env() -> PathBuf {
    if let Some(path) = std::env::var_os(options::SOCKET_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    if let Ok(tmux) = std::env::var("TMUX")
        && let Some(path) = tmux.split(',').next().filter(|p| !p.is_empty())
    {
        return PathBuf::from(path);
    }
    default_socket()
}

fn default_socket() -> PathBuf {
    let base = std::env::var_os("TMUX_TMPDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    default_socket_in(&base)
}

fn default_socket_in(base: &Path) -> PathBuf {
    // As tmux does. If not, this path and the path in `$TMUX` can be
    // different, and one server gets two daemons.
    let base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    let dir = base.join(format!("tmux-{}", nix::unistd::getuid()));
    // With `-S`, tmux does not make this directory. If this fails, tmux
    // reports the path.
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&dir);
    dir.join("default")
}

/// True if this process is in a pane of the server at `socket`.
pub fn inside(socket: &Path) -> bool {
    std::env::var("TMUX")
        .ok()
        .and_then(|t| t.split(',').next().map(PathBuf::from))
        .is_some_and(|p| p == socket)
}

impl RealTmux {
    pub fn from_env() -> Self {
        RealTmux {
            socket: socket_from_env(),
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    fn command(&self, argv: &[String]) -> Command {
        let mut cmd = Command::new("tmux");
        // `-u`: with a locale that is not UTF-8, tmux replaces the separator
        // of the snapshot with `_`.
        cmd.arg("-u").arg("-S").arg(&self.socket).args(argv);
        cmd
    }

    /// Attach this terminal to a session or a pane, or switch the client if
    /// this process is in the same tmux server. Blocks until the client detaches.
    pub fn attach(&self, target: &str) -> Result<ExitStatus, TmuxError> {
        let argv: Vec<String> = if inside(&self.socket) {
            vec!["switch-client".into(), "-t".into(), target.into()]
        } else {
            vec!["attach-session".into(), "-t".into(), target.into()]
        };
        tracing::debug!(target: "tmux", ?argv, "attach");
        let mut cmd = self.command(&argv);
        if !inside(&self.socket) {
            cmd.env_remove("TMUX");
        }
        Ok(cmd.status()?)
    }
}

fn is_server_gone(stderr: &str) -> bool {
    [
        "no server running",
        "error connecting to",
        "server exited unexpectedly",
        "lost server",
    ]
    .iter()
    .any(|m| stderr.contains(m))
}

impl Tmux for RealTmux {
    fn exec(&self, argv: &[String]) -> Result<String, TmuxError> {
        tracing::debug!(target: "tmux", ?argv, "exec");
        let out = self.command(argv).stdin(Stdio::null()).output()?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if is_server_gone(&stderr) {
            Err(TmuxError::ServerGone)
        } else {
            Err(TmuxError::Failed(stderr))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_socket_has_no_symlink_in_its_path() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap().join("real");
        let link = tmp.path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let socket = default_socket_in(&link);
        assert_eq!(socket, default_socket_in(&real));
        assert!(socket.starts_with(&real));
        assert!(socket.parent().unwrap().is_dir());
    }

    #[test]
    fn a_base_directory_that_does_not_exist_stays_as_it_is() {
        let base = Path::new("/nonexistent/kmux");
        assert!(default_socket_in(base).starts_with(base));
    }
}

/// A fake for unit tests: it records each invocation.
#[cfg(test)]
#[derive(Default)]
pub struct FakeTmux {
    calls: std::sync::Mutex<Vec<Vec<String>>>,
    replies: std::sync::Mutex<std::collections::VecDeque<String>>,
}

#[cfg(test)]
impl FakeTmux {
    pub fn reply(&self, out: &str) {
        self.replies.lock().unwrap().push_back(out.to_string());
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl Tmux for FakeTmux {
    fn exec(&self, argv: &[String]) -> Result<String, TmuxError> {
        self.calls.lock().unwrap().push(argv.to_vec());
        Ok(self.replies.lock().unwrap().pop_front().unwrap_or_default())
    }
}
