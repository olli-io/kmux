//! `TmuxCmd`: one tmux command. A list of them becomes one invocation.

use super::{Tmux, TmuxError, options};
use std::path::Path;

/// An option that `apply` sets on a pane that a command made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// The `set-option` flag: `-p` or `-w`. `None`: the session of the pane.
    pub scope: Option<&'static str>,
    pub name: &'static str,
    pub value: String,
}

impl Tag {
    pub fn pane(name: &'static str, value: impl Into<String>) -> Self {
        Tag {
            scope: Some("-p"),
            name,
            value: value.into(),
        }
    }

    pub fn window(name: &'static str, value: impl Into<String>) -> Self {
        Tag {
            scope: Some("-w"),
            name,
            value: value.into(),
        }
    }

    pub fn session(name: &'static str, value: impl Into<String>) -> Self {
        Tag {
            scope: None,
            name,
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxCmd {
    pub args: Vec<String>,
    /// Not empty for a command that makes a pane and prints its id
    /// (`-P -F '#{pane_id}'`). tmux cannot set an option on a pane in the
    /// command that makes it, thus `apply` uses a second invocation.
    pub tags: Vec<Tag>,
}

impl TmuxCmd {
    pub fn new<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        TmuxCmd {
            args: args.into_iter().map(Into::into).collect(),
            tags: Vec::new(),
        }
    }

    /// `swap-pane -d -s <src> -t <dst>`.
    pub fn swap(src: &str, dst: &str) -> Self {
        Self::new(["swap-pane", "-d", "-s", src, "-t", dst])
    }

    pub fn kill_pane(pane: &str) -> Self {
        Self::new(["kill-pane", "-t", pane])
    }

    pub fn select_pane(pane: &str) -> Self {
        Self::new(["select-pane", "-t", pane])
    }

    pub fn resize_width(pane: &str, width: u16) -> Self {
        Self::new(["resize-pane", "-t", pane, "-x", &width.to_string()])
    }

    pub fn set_pane_option(pane: &str, name: &str, value: &str) -> Self {
        Self::new(["set-option", "-p", "-t", pane, name, value])
    }

    /// A command that makes a pane. `args` must not contain `-P` or `-F`.
    pub fn creating<I, S>(args: I, shell_command: &str, tags: Vec<Tag>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut args: Vec<String> = args.into_iter().map(Into::into).collect();
        args.extend(["-P".to_string(), "-F".to_string(), "#{pane_id}".to_string()]);
        args.push(shell_command.to_string());
        TmuxCmd { args, tags }
    }
}

/// The argument list of one tmux invocation for a list of commands.
pub fn chain(cmds: &[TmuxCmd]) -> Vec<String> {
    let mut argv = Vec::new();
    for (i, cmd) in cmds.iter().enumerate() {
        if i > 0 {
            argv.push(";".to_string());
        }
        for arg in &cmd.args {
            // tmux reads a `;` at the end of an argument as a separator.
            match arg.strip_suffix(';') {
                Some(head) => argv.push(format!("{head}\\;")),
                None => argv.push(arg.clone()),
            }
        }
    }
    argv
}

/// Run commands with no tags as one invocation.
pub fn run(tmux: &dyn Tmux, cmds: &[TmuxCmd]) -> Result<String, TmuxError> {
    if cmds.is_empty() {
        return Ok(String::new());
    }
    tmux.exec(&chain(cmds))
}

/// Apply a plan. Commands with no tags go as one chain. A command with tags
/// runs alone, then one more invocation sets the options on the new pane.
/// Returns the ids of the new panes.
pub fn apply(tmux: &dyn Tmux, cmds: &[TmuxCmd]) -> Result<Vec<String>, TmuxError> {
    let mut created = Vec::new();
    let mut batch: Vec<TmuxCmd> = Vec::new();
    for cmd in cmds {
        if cmd.tags.is_empty() {
            batch.push(cmd.clone());
            continue;
        }
        run(tmux, &batch)?;
        batch.clear();
        let out = tmux.exec(&chain(std::slice::from_ref(cmd)))?;
        let pane = out.trim().to_string();
        if !pane.starts_with('%') {
            return Err(TmuxError::Failed(format!("no pane id in '{pane}'")));
        }
        let set: Vec<TmuxCmd> = cmd
            .tags
            .iter()
            .map(|tag| {
                let mut args = vec!["set-option"];
                args.extend(tag.scope);
                args.extend(["-t", &pane, tag.name, &tag.value]);
                TmuxCmd::new(args)
            })
            .collect();
        run(tmux, &set)?;
        created.push(pane);
    }
    run(tmux, &batch)?;
    Ok(created)
}

/// Quote a string for `sh`.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A shell command that runs this binary against the same tmux server.
pub fn self_command(socket: &Path, sub: &str) -> String {
    let exe = crate::domain::self_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "kmux".to_string());
    format!(
        "{}={} {} {sub}",
        options::SOCKET_ENV,
        sh_quote(&socket.display().to_string()),
        sh_quote(&exe)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::FakeTmux;

    #[test]
    fn chain_separates_and_escapes() {
        let cmds = [
            TmuxCmd::swap("%1", "%2"),
            TmuxCmd::new(["new-session", "-d", "echo a;"]),
        ];
        assert_eq!(
            chain(&cmds),
            [
                "swap-pane",
                "-d",
                "-s",
                "%1",
                "-t",
                "%2",
                ";",
                "new-session",
                "-d",
                "echo a\\;"
            ]
        );
    }

    #[test]
    fn apply_sends_plain_commands_as_one_invocation() {
        let tmux = FakeTmux::default();
        apply(
            &tmux,
            &[TmuxCmd::swap("%1", "%2"), TmuxCmd::swap("%3", "%1")],
        )
        .unwrap();
        assert_eq!(tmux.calls().len(), 1);
    }

    #[test]
    fn apply_tags_a_new_pane() {
        let tmux = FakeTmux::default();
        tmux.reply("%7\n");
        let created = apply(
            &tmux,
            &[TmuxCmd::creating(
                ["split-window", "-d"],
                "sleep 1",
                vec![Tag::pane(options::ROLE, "slot")],
            )],
        )
        .unwrap();
        assert_eq!(created, ["%7"]);
        let calls = tmux.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[1],
            ["set-option", "-p", "-t", "%7", "@kmux_role", "slot"]
        );
    }

    #[test]
    fn quote_handles_single_quote() {
        assert_eq!(sh_quote("a'b"), "'a'\\''b'");
    }
}
