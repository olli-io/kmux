//! One pass: snapshot -> plan -> apply, until the plan is empty.

use super::plan::{Want, attach_request, plan, select_shown};
use crate::tmux::{Snapshot, Tmux, TmuxCmd, TmuxError, apply, snapshot::snapshot};
use std::time::{Duration, Instant};

/// A repair can need more than one plan (for example: make the sidebar,
/// then the slot pane). This is the limit for one pass.
const MAX_ROUNDS: usize = 6;
/// The time that a new client of the slot gets to attach.
const CLIENT_WAIT: Duration = Duration::from_secs(1);
const CLIENT_POLL: Duration = Duration::from_millis(10);

/// Read a snapshot. The terminal of `kmux slot` is not in tmux: add it.
fn read(tmux: &dyn Tmux, want: &Want) -> Result<Snapshot, TmuxError> {
    let mut snap = snapshot(tmux)?;
    snap.slot_tty.clone_from(&want.slot_tty);
    Ok(snap)
}

/// Read snapshots until the server has the client of the slot.
fn await_client(tmux: &dyn Tmux, want: &Want) -> Result<(Snapshot, bool), TmuxError> {
    let deadline = Instant::now() + CLIENT_WAIT;
    loop {
        let snap = read(tmux, want)?;
        if snap.slot_client().is_some() {
            return Ok((snap, true));
        }
        if Instant::now() >= deadline {
            return Ok((snap, false));
        }
        std::thread::sleep(CLIENT_POLL);
    }
}

/// Run one pass. `extra` gives more commands for a snapshot (status marks);
/// they go into the same invocation. `attach` asks `kmux slot` to attach its
/// terminal to an agent pane, and returns false if it cannot. Returns the
/// last snapshot.
pub fn pass(
    tmux: &dyn Tmux,
    want: &Want,
    extra: &dyn Fn(&Snapshot) -> Vec<TmuxCmd>,
    attach: &dyn Fn(&str) -> bool,
) -> Result<Snapshot, TmuxError> {
    let mut snap = read(tmux, want)?;
    let mut asked = false;
    for round in 0..=MAX_ROUNDS {
        let mut cmds = plan(&snap, want);
        if round == 0 {
            cmds.extend(select_shown(&snap, want));
        }
        cmds.extend(extra(&snap));
        // One request for each pass: a terminal that does not attach is not
        // asked again.
        let pane = attach_request(&snap, want).filter(|_| !asked);
        if cmds.is_empty() && pane.is_none() {
            break;
        }
        if round == MAX_ROUNDS {
            tracing::warn!("no stable state after {MAX_ROUNDS} plans: {cmds:?}");
            break;
        }
        match apply(tmux, &cmds) {
            Ok(_) => {}
            Err(TmuxError::ServerGone) => return Err(TmuxError::ServerGone),
            // The state changed after the snapshot. Plan again.
            Err(e) => tracing::warn!("plan failed: {e}"),
        }
        // A client of the slot terminal attaches some time after the
        // request.
        let starts_client = pane.is_some_and(|pane| {
            asked = true;
            attach(pane)
        });
        if starts_client {
            let (next, attached) = await_client(tmux, want)?;
            snap = next;
            if !attached {
                // Do not start the client again in this pass.
                tracing::warn!("the client of the slot did not attach");
                break;
            }
        } else {
            snap = read(tmux, want)?;
        }
    }
    Ok(snap)
}
