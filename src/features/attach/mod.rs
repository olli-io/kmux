//! `kmux attach <kind> [dir]`: attach this terminal to the home session.

use crate::domain::{AgentId, Kind, Location};
use crate::proto::{self, Request};
use crate::tmux::{RealTmux, snapshot::snapshot};
use anyhow::{Context, Result, bail};
use std::path::Path;

pub fn run(tmux: &RealTmux, kind: Kind, dir: Option<&Path>) -> Result<()> {
    let dir = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().context("no current directory")?,
    };
    let id = AgentId::new(kind, &Location::resolve(&dir)?.dir);
    let snap = snapshot(tmux).map_err(|_| anyhow::anyhow!("no agent {id}"))?;
    let pane = snap.agent(&id).with_context(|| format!("no agent {id}"))?;
    let home = snap.home_session(pane).to_string();
    // The agent pane is in the UI window: the daemon sends it home first.
    if pane.ui {
        proto::call(
            tmux.socket(),
            &Request::Hide {
                agent: Some(id.clone()),
            },
        )?;
    }
    let status = tmux.attach(&home)?;
    if !status.success() {
        bail!("tmux cannot attach to the session of {id}");
    }
    Ok(())
}
