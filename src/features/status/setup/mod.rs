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

/// Write a file with a temporary file and a rename.
fn write_atomic(path: &Path, content: &str) -> Result<()> {
    let dir = path.parent().context("the path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let name = path.file_name().context("the path has no file name")?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    write().with_context(|| format!("cannot write {}", path.display()))
}

/// The state of a file that must be equal to the bundled source.
fn check_file(path: &Path, source: &str) -> Result<State> {
    match std::fs::read_to_string(path) {
        Ok(content) if content == source => Ok(State::Installed),
        Ok(_) => Ok(State::UpdateAvailable),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::NotInstalled),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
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
/// Returns false if `check_only` found hooks that are not installed.
pub fn run(check_only: bool, out: &mut impl Write) -> Result<bool> {
    let mut complete = true;
    for (kind, dir, check, install) in targets() {
        let Some(dir) = dir else {
            writeln!(out, "{kind}: {}", State::NotFound.text())?;
            continue;
        };
        let state = check(&dir)?;
        if check_only || matches!(state, State::NotFound | State::Installed) {
            writeln!(out, "{kind}: {}", state.text())?;
            complete &= matches!(state, State::NotFound | State::Installed);
        } else {
            writeln!(out, "{kind}: {}", install(&dir)?)?;
        }
    }
    Ok(complete)
}
