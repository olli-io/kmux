//! OpenCode 1.x: write the status plugin. Ported from workmux
//! `src/agent_setup/opencode.rs` (MIT, workmux contributors). The plugin
//! layout of OpenCode 2 is not ported.

use super::{State, check_file, write_atomic};
use anyhow::Result;
use std::path::{Path, PathBuf};

const PLUGIN_SOURCE: &str = include_str!("../../../../resources/opencode/kmux-status.ts");

/// `$OPENCODE_CONFIG_DIR`, `$XDG_CONFIG_HOME/opencode`, or `~/.config/opencode`.
pub fn config_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = var("OPENCODE_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Some(xdg) = var("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(xdg).join("opencode"));
    }
    home::home_dir().map(|h| h.join(".config/opencode"))
}

fn plugin_path(dir: &Path) -> PathBuf {
    dir.join("plugins/kmux-status.ts")
}

pub fn check(dir: &Path) -> Result<State> {
    if !dir.is_dir() {
        return Ok(State::NotFound);
    }
    check_file(&plugin_path(dir), PLUGIN_SOURCE)
}

pub fn install(dir: &Path) -> Result<String> {
    let path = plugin_path(dir);
    write_atomic(&path, PLUGIN_SOURCE)?;
    Ok(format!(
        "installed the plugin {}. Start OpenCode again to use it.",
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
        std::fs::write(plugin_path(tmp.path()), "// old").unwrap();
        assert_eq!(check(tmp.path()).unwrap(), State::UpdateAvailable);
    }
}
