//! JSON hook helpers. Ported from workmux `src/agent_setup/hooks.rs` (MIT,
//! workmux contributors).

use crate::features::status::parse_state;
use anyhow::{Context, Result};
use serde_json::Value;

/// The exact command only: `kmux status done; notify-send` is of the user.
fn is_kmux_hook_command(command: &str) -> bool {
    command
        .trim()
        .strip_prefix("kmux status ")
        .is_some_and(|state| parse_state(state).is_some())
}

/// True if any hook command of the settings is a kmux command.
pub fn has_kmux_hooks(settings: &Value) -> bool {
    let Some(events) = settings.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    events
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
        .any(is_kmux_hook_command)
}

fn groups_have_hook(groups: &[Value], required_group: &Value, required_hook: &Value) -> bool {
    groups.iter().any(|group| {
        group.get("matcher") == required_group.get("matcher")
            && group
                .get("hooks")
                .and_then(Value::as_array)
                .is_some_and(|installed_hooks| {
                    installed_hooks
                        .iter()
                        .any(|installed| installed.get("command") == required_hook.get("command"))
                })
    })
}

/// Check whether every required hook command is present in the same event and matcher scope.
pub fn has_required_hook_commands(config_root: &Value, required_hooks: &Value) -> bool {
    let Some(installed_events) = config_root.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    let Some(required_events) = required_hooks.as_object() else {
        return false;
    };

    required_events.iter().all(|(event, required_groups)| {
        let Some(installed_groups) = installed_events.get(event).and_then(Value::as_array) else {
            return false;
        };
        required_groups
            .as_array()
            .into_iter()
            .flatten()
            .all(|required_group| {
                required_group
                    .get("hooks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .all(|required_hook| {
                        groups_have_hook(installed_groups, required_group, required_hook)
                    })
            })
    })
}

fn is_required(
    required_hooks: &Value,
    event: &str,
    matcher: Option<&Value>,
    command: &str,
) -> bool {
    required_hooks
        .get(event)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|group| group.get("matcher") == matcher)
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .any(|hook| hook.get("command").and_then(Value::as_str) == Some(command))
}

fn is_stale(required_hooks: &Value, event: &str, matcher: Option<&Value>, hook: &Value) -> bool {
    hook.get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| is_kmux_hook_command(c) && !is_required(required_hooks, event, matcher, c))
}

/// True if an event and matcher has a kmux command that the required hooks do
/// not have: a hook of an older kmux.
pub fn has_stale_hook_commands(config_root: &Value, required_hooks: &Value) -> bool {
    let Some(events) = config_root.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    events.iter().any(|(event, groups)| {
        groups.as_array().into_iter().flatten().any(|group| {
            group
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|hook| is_stale(required_hooks, event, group.get("matcher"), hook))
        })
    })
}

/// Remove the kmux commands that the required hooks do not have. User hooks
/// stay. A group or an event that becomes empty is removed.
pub fn remove_stale_hook_commands(config_root: &mut Value, required_hooks: &Value) {
    let Some(events) = config_root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for (event, groups) in events.iter_mut() {
        let Some(groups) = groups.as_array_mut() else {
            continue;
        };
        groups.retain_mut(|group| {
            let matcher = group.get("matcher").cloned();
            let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = hooks.len();
            hooks.retain(|hook| !is_stale(required_hooks, event, matcher.as_ref(), hook));
            hooks.len() == before || !hooks.is_empty()
        });
    }
    events.retain(|_, groups| groups.as_array().is_none_or(|g| !g.is_empty()));
}

/// Merge only missing hook commands into their event and matcher scope.
///
/// Existing groups and user hooks remain unchanged. A required command already
/// present in a group with the same matcher is not added again, even when that
/// group also contains user hooks.
pub fn merge_missing_hook_commands(config_root: &mut Value, hooks_to_add: &Value) -> Result<()> {
    let config_obj = config_root
        .as_object_mut()
        .context("config root is not an object")?;

    if !config_obj.contains_key("hooks") {
        config_obj.insert("hooks".to_string(), Value::Object(serde_json::Map::new()));
    }

    let existing_hooks = config_obj
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .context("hooks value is not an object")?;
    let hooks_map = hooks_to_add
        .as_object()
        .context("hooks to add is not an object")?;

    for (event, hook_groups) in hooks_map {
        let Some(required_groups) = hook_groups.as_array() else {
            continue;
        };
        let existing_groups = existing_hooks
            .entry(event.clone())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .with_context(|| format!("hooks.{event} is not an array"))?;

        for required_group in required_groups {
            let Some(required_hook_list) = required_group.get("hooks").and_then(Value::as_array)
            else {
                continue;
            };
            let missing: Vec<Value> = required_hook_list
                .iter()
                .filter(|required_hook| {
                    !groups_have_hook(existing_groups, required_group, required_hook)
                })
                .cloned()
                .collect();
            if missing.is_empty() {
                continue;
            }

            let mut addition = required_group.clone();
            addition["hooks"] = Value::Array(missing);
            existing_groups.push(addition);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn required() -> Value {
        json!({
            "Stop": [{"hooks": [{"type": "command", "command": "kmux status done"}]}],
            "Notification": [{
                "matcher": "permission_prompt",
                "hooks": [{"type": "command", "command": "kmux status waiting"}]
            }]
        })
    }

    #[test]
    fn has_kmux_hooks_finds_only_kmux_commands() {
        assert!(!has_kmux_hooks(&json!({})));
        assert!(!has_kmux_hooks(&json!({
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "afplay x"}]}]}
        })));
        assert!(has_kmux_hooks(&json!({
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "kmux status done"}]}]}
        })));
    }

    #[test]
    fn merge_keeps_user_hooks_and_adds_no_duplicate() {
        let mut settings = json!({
            "other": true,
            "hooks": {
                "Stop": [{"hooks": [
                    {"type": "command", "command": "afplay x"},
                    {"type": "command", "command": "kmux status done"}
                ]}]
            }
        });
        assert!(!has_required_hook_commands(&settings, &required()));
        merge_missing_hook_commands(&mut settings, &required()).unwrap();
        assert!(has_required_hook_commands(&settings, &required()));
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(
            settings["hooks"]["Notification"][0]["matcher"],
            "permission_prompt"
        );
        assert_eq!(settings["other"], true);

        let before = settings.clone();
        merge_missing_hook_commands(&mut settings, &required()).unwrap();
        assert_eq!(settings, before);
    }

    #[test]
    fn required_hooks_respect_the_matcher_scope() {
        let settings = json!({
            "hooks": {
                "Stop": [{"hooks": [{"type": "command", "command": "kmux status done"}]}],
                "Notification": [{
                    "matcher": "idle_prompt",
                    "hooks": [{"type": "command", "command": "kmux status waiting"}]
                }]
            }
        });
        assert!(!has_required_hook_commands(&settings, &required()));
    }

    #[test]
    fn stale_kmux_commands_are_removed_and_user_hooks_stay() {
        let mut settings = json!({"hooks": {
            "Stop": [{"hooks": [
                {"type": "command", "command": "kmux status done"},
                {"type": "command", "command": "notify-send done"}
            ]}],
            "SubagentStop": [{"hooks": [
                {"type": "command", "command": "kmux status working"}
            ]}],
            "SubagentStart": [{"hooks": [
                {"type": "command", "command": "kmux status working"},
                {"type": "command", "command": "user-hook"}
            ]}]
        }});
        let required = json!({
            "Stop": [{"hooks": [{"type": "command", "command": "kmux status done"}]}],
            "PostToolUse": [{"hooks": [{"type": "command", "command": "kmux status working"}]}]
        });
        assert!(has_stale_hook_commands(&settings, &required));
        remove_stale_hook_commands(&mut settings, &required);
        assert!(!has_stale_hook_commands(&settings, &required));
        assert_eq!(
            settings,
            json!({"hooks": {
                "Stop": [{"hooks": [
                    {"type": "command", "command": "kmux status done"},
                    {"type": "command", "command": "notify-send done"}
                ]}],
                "SubagentStart": [{"hooks": [
                    {"type": "command", "command": "user-hook"}
                ]}]
            }})
        );
    }

    #[test]
    fn a_user_command_stays_and_a_wrong_matcher_is_stale() {
        let user = json!({"hooks": {
            "Stop": [{"hooks": [
                {"type": "command", "command": "kmux status done; notify-send done"}
            ]}]
        }});
        let mut settings = user.clone();
        assert!(!has_stale_hook_commands(&settings, &required()));
        settings["hooks"]["Notification"] = json!([{
            "matcher": "idle_prompt",
            "hooks": [{"type": "command", "command": "kmux status waiting"}]
        }]);
        assert!(has_stale_hook_commands(&settings, &required()));
        remove_stale_hook_commands(&mut settings, &required());
        assert_eq!(settings, user);
    }

    #[test]
    fn merge_errors_on_a_wrong_shape() {
        assert!(merge_missing_hook_commands(&mut json!([]), &required()).is_err());
        assert!(
            merge_missing_hook_commands(&mut json!({"hooks": {"Stop": 1}}), &required()).is_err()
        );
    }
}
