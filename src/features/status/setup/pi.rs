//! pi: write the status extension. Ported from workmux
//! `src/agent_setup/pi.rs` (MIT, workmux contributors). pi has no `waiting`
//! event.

use super::{State, check_file, write_atomic};
use anyhow::Result;
use std::path::{Path, PathBuf};

const EXTENSION_SOURCE: &str = include_str!("../../../../resources/pi/kmux-status.ts");

/// `$PI_CODING_AGENT_DIR`, or `~/.pi/agent`.
pub fn config_dir() -> Option<PathBuf> {
    match std::env::var_os("PI_CODING_AGENT_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home::home_dir().map(|h| h.join(".pi/agent")),
    }
}

fn extension_path(dir: &Path) -> PathBuf {
    dir.join("extensions/kmux-status.ts")
}

pub fn check(dir: &Path) -> Result<State> {
    if !dir.is_dir() {
        return Ok(State::NotFound);
    }
    check_file(&extension_path(dir), EXTENSION_SOURCE)
}

pub fn install(dir: &Path) -> Result<String> {
    let path = extension_path(dir);
    write_atomic(&path, EXTENSION_SOURCE)?;
    Ok(format!(
        "installed the extension {}. Start pi again to use it.",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_and_check() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(check(tmp.path()).unwrap(), State::NotInstalled);
        install(tmp.path()).unwrap();
        assert_eq!(check(tmp.path()).unwrap(), State::Installed);
    }
}
