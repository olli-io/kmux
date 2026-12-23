//! `kmux setup [--check]`: install the status hooks of each agent CLI.
//! Ported from workmux `src/agent_setup/` (MIT, workmux contributors).

pub mod claude;
pub mod hooks;
pub mod opencode;
pub mod pi;

use crate::domain::Kind;
use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The agent CLI has no config directory.
    NotFound,
    NotInstalled,
    UpdateAvailable,
    Installed,
}

impl State {
    fn text(self) -> &'static str {
        match self {
            State::NotFound => "not found",
            State::NotInstalled => "not installed",
            State::UpdateAvailable => "update available",
            State::Installed => "installed",
        }
    }
}

/// Write a file with a temporary file and a rename. A symlink stays, and an
/// old file keeps its mode: the config can be in a dotfiles repository.
fn write_atomic(path: &Path, content: &str) -> Result<()> {
    let dir = path.parent().context("the path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let (target, permissions) = if path.symlink_metadata().is_ok() {
        let old = || -> std::io::Result<_> {
            let target = path.canonicalize()?;
            let permissions = target.metadata()?.permissions();
            Ok((target, Some(permissions)))
        };
        old().with_context(|| format!("cannot read {}", path.display()))?
    } else {
        (path.to_path_buf(), None)
    };
    let dir = target.parent().context("the path has no parent")?;
    let name = target.file_name().context("the path has no file name")?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, &target)
    };
    write().with_context(|| format!("cannot write {}", path.display()))
}

/// The state of a plugin file in the config directory `dir`. It must be equal
/// to the bundled source.
fn check_plugin(dir: &Path, path: &Path, source: &str) -> Result<State> {
    if !dir.is_dir() {
        return Ok(State::NotFound);
    }
    match std::fs::read_to_string(path) {
        Ok(content) if content == source => Ok(State::Installed),
        Ok(_) => Ok(State::UpdateAvailable),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::NotInstalled),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// `what` and `agent` are for the message to the user.
fn install_plugin(path: &Path, source: &str, what: &str, agent: &str) -> Result<String> {
    write_atomic(path, source)?;
    Ok(format!(
        "installed the {what} {}. Start {agent} again to use it.",
        path.display()
    ))
}

type Check = fn(&Path) -> Result<State>;
type Install = fn(&Path) -> Result<String>;

fn targets() -> [(Kind, Option<PathBuf>, Check, Install); 3] {
    [
        (
            Kind::Claude,
            claude::config_dir(),
            claude::check,
            claude::install,
        ),
        (
            Kind::Opencode,
            opencode::config_dir(),
            opencode::check,
            opencode::install,
        ),
        (Kind::Pi, pi::config_dir(), pi::check, pi::install),
    ]
}

/// Install the hooks for each agent CLI that is found, or report the state.
/// An error of one agent does not stop the others. Returns false if there was
/// an error, or if `check_only` found hooks that are not installed.
pub fn run(check_only: bool, out: &mut impl Write) -> Result<bool> {
    let mut complete = true;
    for (kind, dir, check, install) in targets() {
        let Some(dir) = dir else {
            writeln!(out, "{kind}: {}", State::NotFound.text())?;
            continue;
        };
        let result = check(&dir).and_then(|state| {
            let ready = matches!(state, State::NotFound | State::Installed);
            if check_only || ready {
                complete &= ready;
                Ok(state.text().to_string())
            } else {
                install(&dir)
            }
        });
        match result {
            Ok(text) => writeln!(out, "{kind}: {text}")?,
            Err(e) => {
                complete = false;
                writeln!(out, "{kind}: error: {e:#}")?;
            }
        }
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn write_keeps_the_symlink_and_the_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.json");
        let link = tmp.path().join("link.json");
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, "new").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        let mode = real.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
