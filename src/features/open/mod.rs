//! `kmux` with no arguments: make the UI session if necessary, start the
//! daemon, then attach or switch-client to the UI session.

use crate::proto::{self, Request};
use crate::tmux::{
    RealTmux, Snapshot, Tag, TmuxCmd, TmuxError, apply, options, self_command, snapshot::snapshot,
};
use anyhow::{Context, Result, bail};

/// The command that makes the UI session: one window with the sidebar pane.
/// The daemon adds the slot pane.
pub fn ui_session_cmd(sidebar_command: &str) -> TmuxCmd {
    TmuxCmd::creating(
        [
            "new-session",
            "-d",
            "-s",
            options::UI_SESSION,
            "-n",
            options::UI_SESSION,
        ],
        sidebar_command,
        vec![
            Tag::pane(options::ROLE, options::ROLE_SIDEBAR),
            Tag::window(options::UI, "1"),
        ],
    )
}

/// Make the UI session if it does not exist, and start the daemon.
pub fn ensure(tmux: &RealTmux) -> Result<()> {
    let snap = match snapshot(tmux) {
        Ok(snap) => snap,
        Err(TmuxError::ServerGone) => Snapshot::default(),
        Err(e) => return Err(e.into()),
    };
    if snap.ui().is_none() {
        let sidebar = self_command(tmux.socket(), "_sidebar");
        apply(tmux, &[ui_session_cmd(&sidebar)]).context("cannot make the UI session")?;
    }
    // An empty slot gets the first agent of the list. An agent on view or an
    // open picker (a second terminal) stays.
    let first = Request::Show {
        agent: None,
        next: true,
        prev: false,
        focus: false,
    };
    // The daemon knows the slot: with `kmux slot`, it is not in the snapshot.
    let in_use = proto::client::connect_or_start(tmux.socket())
        .and_then(|mut conn| conn.subscribe())
        .is_ok_and(|published| published.on_view.is_some() || published.picker);
    let request = if in_use { Request::Notify } else { first };
    match proto::call(tmux.socket(), &request) {
        Ok(()) | Err(proto::ProtoError::Daemon(_)) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

pub fn run(tmux: &RealTmux) -> Result<()> {
    ensure(tmux)?;
    let snap = snapshot(tmux)?;
    let ui = snap.ui().context("the UI session is gone")?;
    let status = tmux.attach(ui.session_id)?;
    if !status.success() {
        bail!("tmux cannot attach to the UI session");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_session_has_the_sidebar_role_and_the_ui_mark() {
        let cmd = ui_session_cmd("SIDEBAR");
        assert_eq!(
            cmd.args,
            [
                "new-session",
                "-d",
                "-s",
                "kmux",
                "-n",
                "kmux",
                "-P",
                "-F",
                "#{pane_id}",
                "SIDEBAR"
            ]
        );
        assert_eq!(
            cmd.tags,
            vec![
                Tag::pane("@kmux_role", "sidebar"),
                Tag::window("@kmux_ui", "1")
            ]
        );
    }
}
