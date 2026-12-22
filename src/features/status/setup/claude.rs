//! Claude Code: merge the hooks into `settings.json`. Ported from workmux
//! `src/agent_setup/claude.rs` (MIT, workmux contributors).

use super::{State, hooks, write_atomic};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

const HOOKS_JSON: &str = include_str!("../../../../resources/claude/hooks.json");

fn required_hooks() -> Result<Value> {
    serde_json::from_str(HOOKS_JSON).context("the bundled Claude hooks are not valid JSON")
}

/// `$CLAUDE_CONFIG_DIR`, or `~/.claude`.
pub fn config_dir() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home::home_dir().map(|h| h.join(".claude")),
    }
}

fn read_settings(path: &Path) -> Result<Option<Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Some(Value::Object(Default::default()))),
        Ok(text) => {
            Ok(Some(serde_json::from_str(&text).with_context(|| {
                format!("{} is not valid JSON", path.display())
            })?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

pub fn check(dir: &Path) -> Result<State> {
    if !dir.is_dir() {
        return Ok(State::NotFound);
    }
    let Some(settings) = read_settings(&dir.join("settings.json"))? else {
        return Ok(State::NotInstalled);
    };
    let required = required_hooks()?;
    Ok(
        if hooks::has_required_hook_commands(&settings, &required)
            && !hooks::has_stale_hook_commands(&settings, &required)
        {
            State::Installed
        } else if hooks::has_kmux_hooks(&settings) {
            State::UpdateAvailable
        } else {
            State::NotInstalled
        },
    )
}

pub fn install(dir: &Path) -> Result<String> {
    let path = dir.join("settings.json");
    let mut settings = read_settings(&path)?.unwrap_or_else(|| Value::Object(Default::default()));
    let required = required_hooks()?;
    // A hook of an older kmux can report a wrong state.
    hooks::remove_stale_hook_commands(&mut settings, &required);
    hooks::merge_missing_hook_commands(&mut settings, &required)?;
    write_atomic(&path, &(serde_json::to_string_pretty(&settings)? + "\n"))?;
    Ok(format!("installed the hooks in {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_hooks_have_the_events_of_the_spec() {
        let hooks = required_hooks().unwrap();
        let command = |event: &str| hooks[event][0]["hooks"][0]["command"].clone();
        assert_eq!(command("UserPromptSubmit"), "kmux status working");
        assert_eq!(command("PostToolUse"), "kmux status working");
        // No subagent events: the recap of Claude Code runs them after
        // the turn is done.
        assert!(hooks.get("SubagentStart").is_none());
        assert!(hooks.get("SubagentStop").is_none());
        assert_eq!(command("Notification"), "kmux status waiting");
        assert_eq!(command("Stop"), "kmux status done");
        assert_eq!(command("Interrupt"), "kmux status clear");
    }

    #[test]
    fn install_keeps_the_other_settings() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(check(&tmp.path().join("none")).unwrap(), State::NotFound);
        assert_eq!(check(tmp.path()).unwrap(), State::NotInstalled);
        let path = tmp.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"model":"x","hooks":{"Stop":[{"hooks":[{"type":"command","command":"afplay x"}]}]}}"#,
        )
        .unwrap();
        assert_eq!(check(tmp.path()).unwrap(), State::NotInstalled);
        install(tmp.path()).unwrap();
        assert_eq!(check(tmp.path()).unwrap(), State::Installed);
        let settings: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(settings["model"], "x");
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 2);
        // A second install changes nothing.
        let before = std::fs::read_to_string(&path).unwrap();
        install(tmp.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn a_part_of_the_hooks_is_an_update() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("settings.json"),
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"kmux status done"}]}]}}"#,
        )
        .unwrap();
        assert_eq!(check(tmp.path()).unwrap(), State::UpdateAvailable);
    }

    #[test]
    fn invalid_json_is_an_error_and_is_not_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(&path, "{oops").unwrap();
        assert!(install(tmp.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{oops");
    }
}
