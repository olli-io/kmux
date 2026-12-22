//! The global tmux hooks at index `[90]` that run `kmux _notify`, and the
//! server option that the sidebar needs.

use crate::tmux::TmuxCmd;

pub const EVENTS: [&str; 8] = [
    "pane-exited",
    "after-kill-pane",
    "session-created",
    "session-closed",
    "client-attached",
    "client-detached",
    "client-session-changed",
    "window-resized",
];

const INDEX: u32 = 90;

/// Quote a string for the tmux command parser. `#` is doubled because
/// `run-shell` expands formats.
fn tmux_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('#', "##");
    format!("\"{escaped}\"")
}

pub fn install_cmds(notify_shell_command: &str) -> Vec<TmuxCmd> {
    let action = format!("run-shell -b {}", tmux_quote(notify_shell_command));
    EVENTS
        .iter()
        .map(|event| TmuxCmd::new(["set-hook", "-g", &format!("{event}[{INDEX}]"), &action]))
        // The sidebar must know when it gets the focus.
        .chain([TmuxCmd::new(["set-option", "-s", "focus-events", "on"])])
        .collect()
}

pub fn remove_cmds() -> Vec<TmuxCmd> {
    EVENTS
        .iter()
        .map(|event| TmuxCmd::new(["set-hook", "-gu", &format!("{event}[{INDEX}]")]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_sets_each_hook_at_index_90() {
        let cmds = install_cmds("X='a b' '/bin/new mux' _notify");
        assert_eq!(cmds.len(), EVENTS.len() + 1);
        assert_eq!(cmds[8].args, ["set-option", "-s", "focus-events", "on"]);
        assert_eq!(
            cmds[0].args,
            [
                "set-hook",
                "-g",
                "pane-exited[90]",
                "run-shell -b \"X='a b' '/bin/new mux' _notify\""
            ]
        );
        assert_eq!(
            remove_cmds()[7].args,
            ["set-hook", "-gu", "window-resized[90]"]
        );
    }

    #[test]
    fn quote_escapes_tmux_characters() {
        assert_eq!(tmux_quote(r#"a"b$c#d\e"#), r#""a\"b\$c##d\\e""#);
    }
}
