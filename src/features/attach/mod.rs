//! `kmux attach <kind> [dir]`: attach this terminal to the home session.

use crate::domain::{AgentId, Kind, Location};
use crate::proto::{self, Request};
use crate::tmux::{RealTmux, Snapshot, TmuxError, snapshot::snapshot};
use anyhow::{Context, Result, bail};
use std::path::Path;

pub fn run(tmux: &RealTmux, kind: Kind, dir: Option<&Path>) -> Result<()> {
    let dir = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().context("no current directory")?,
    };
    let id = AgentId::new(kind, &Location::resolve(&dir)?.dir);
    let read = || match snapshot(tmux) {
        Err(TmuxError::ServerGone) => Ok(Snapshot::default()),
        other => other,
    };
    let no_agent = || format!("no agent {id}");
    let mut snap = read()?;
    // The agent pane is in the UI window: the daemon sends it home first.
    if snap.agent(&id).with_context(no_agent)?.ui {
        proto::call(
            tmux.socket(),
            &Request::Hide {
                agent: Some(id.clone()),
            },
        )?;
        snap = read()?;
    }
    let pane = snap.agent(&id).with_context(no_agent)?;
    let status = tmux.attach(snap.home_session(pane))?;
    if !status.success() {
        bail!("tmux cannot attach to the session of {id}");
    }
    Ok(())
}
