//! The pure planner of the UI window: show an agent (4.3) and repair (4.4).

use crate::config::Width;
use crate::domain::AgentId;
use crate::tmux::{Pane, Role, Snapshot, Tag, TmuxCmd, options, snapshot::Client};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Show {
    /// Do not change the slot.
    Keep,
    /// Put this agent in the slot. `focus` makes the slot the active pane.
    Agent { id: AgentId, focus: bool },
    /// Show no agent in the slot. With `only`: only if that agent is on view.
    Nothing { only: Option<AgentId> },
}

#[derive(Debug, Clone)]
pub struct Want {
    pub show: Show,
    pub sidebar_width: Width,
    /// The shell command of the sidebar pane.
    pub sidebar_cmd: String,
    /// The shell command that shows the text of the empty slot.
    pub placeholder_cmd: String,
    /// The terminal of `kmux slot`, when one is registered. The slot is
    /// then the tmux client of that terminal, and no pane.
    pub slot_tty: Option<String>,
}

fn slot_tag() -> Vec<Tag> {
    vec![Tag::pane(options::ROLE, options::ROLE_SLOT)]
}

/// workmux in its global mode adds its own sidebar pane to each new session.
/// In a kmux session that pane is a second slot. Put the kmux sessions
/// in the workmux opt-out list, and remove the workmux sidebars from them.
fn evict_workmux(snap: &Snapshot) -> Vec<TmuxCmd> {
    let mut cmds = Vec::new();
    if !snap.panes.iter().any(|p| p.workmux_sidebar) {
        return cmds;
    }
    let ours: BTreeSet<&str> = snap
        .panes
        .iter()
        .filter(|p| p.ui || p.role.is_some() || p.agent.is_some())
        .map(|p| p.session_id.as_str())
        .collect();
    if ours
        .iter()
        .any(|id| !snap.workmux_optout.iter().any(|o| o == id))
    {
        let mut all: BTreeSet<&str> = snap.workmux_optout.iter().map(String::as_str).collect();
        all.extend(&ours);
        let value = all.into_iter().collect::<Vec<_>>().join(" ");
        cmds.push(TmuxCmd::new([
            "set-option",
            "-g",
            options::WORKMUX_OPTOUT,
            &value,
        ]));
    }
    cmds.extend(
        snap.panes
            .iter()
            .filter(|p| p.workmux_sidebar && p.role.is_none() && p.agent.is_none())
            .filter(|p| ours.contains(p.session_id.as_str()))
            .map(|p| TmuxCmd::kill_pane(&p.id)),
    );
    cmds
}

/// The agent to show. An agent that does not exist is not a request.
fn target<'a>(snap: &'a Snapshot, want: &Want) -> Option<&'a Pane> {
    match &want.show {
        Show::Agent { id, .. } => snap.agent(id),
        _ => None,
    }
}

/// The pane that the terminal of `kmux slot` must attach to: a request to
/// show an agent, while that terminal has no client. tmux cannot start a
/// client in a terminal that is not its own, thus the daemon asks `kmux slot`.
pub fn attach_request<'a>(snap: &'a Snapshot, want: &Want) -> Option<&'a str> {
    want.slot_tty.as_ref()?;
    snap.ui()?;
    // An agent pane in the UI window goes home first.
    if snap.slot_client().is_some() || snap.agents().any(|p| p.ui) {
        return None;
    }
    target(snap, want).map(|agent| agent.id.as_str())
}

/// The target is the pane, not the session: the user can have a different
/// current window in the home session.
fn switch_client(client: &Client, agent: &Pane) -> TmuxCmd {
    TmuxCmd::new(["switch-client", "-c", &client.name, "-t", &agent.id])
}

/// Select the window of the agent to show, when the client of the slot is in
/// its session already. The snapshot does not tell the current window, thus
/// this is not in `plan`: the result would never be empty.
pub fn select_shown(snap: &Snapshot, want: &Want) -> Option<TmuxCmd> {
    let client = snap.slot_client()?;
    let agent = target(snap, want)?;
    (client.session_id == agent.session_id).then(|| switch_client(client, agent))
}

/// The commands for the client of the terminal of `kmux slot`.
fn client_cmds(snap: &Snapshot, want: &Want) -> Vec<TmuxCmd> {
    let mut cmds = Vec::new();
    let Some(client) = snap.slot_client() else {
        // `attach_request` starts the client.
        return cmds;
    };
    let shown = snap.on_view();
    let hide = || TmuxCmd::new(["detach-client", "-t", &client.name]);
    match (&want.show, target(snap, want)) {
        (Show::Agent { .. }, Some(agent)) => {
            if client.session_id != agent.session_id {
                cmds.push(switch_client(client, agent));
            }
        }
        (Show::Nothing { only }, _) => {
            let other = shown.is_some_and(|pane| {
                only.as_ref()
                    .is_some_and(|id| pane.agent.as_ref() != Some(id))
            });
            if !other {
                cmds.push(hide());
            }
        }
        // The slot shows agents only: a session with no agent goes out.
        _ if shown.is_none() => cmds.push(hide()),
        _ => {}
    }
    cmds
}

/// The commands for the size of the home windows. A home window with no
/// client gets the size of the slot (`cell`): an agent pane that comes into
/// the slot then keeps its size, and its program does not draw again. A
/// home window with a client follows that client. With `release`, each home
/// window follows its clients.
fn size_cmds(snap: &Snapshot, cell: Option<(u16, u16)>, release: bool) -> Vec<TmuxCmd> {
    let mut cmds = Vec::new();
    for pane in snap
        .panes
        .iter()
        .filter(|p| !p.ui && (p.is_agent() || p.is_slot()))
    {
        let clients = snap.session_clients(&pane.session_id) > 0;
        let alone = pane.width == pane.window_width && pane.height == pane.window_height;
        match cell {
            _ if release || clients => {
                if pane.window_manual {
                    cmds.push(TmuxCmd::new([
                        "set-option",
                        "-w",
                        "-u",
                        "-t",
                        &pane.window_id,
                        "window-size",
                    ]));
                }
            }
            Some((width, height))
                if alone && (width, height) != (pane.window_width, pane.window_height) =>
            {
                cmds.push(TmuxCmd::new([
                    "resize-window",
                    "-t",
                    &pane.window_id,
                    "-x",
                    &width.to_string(),
                    "-y",
                    &height.to_string(),
                ]));
            }
            _ => {}
        }
    }
    cmds
}

/// A session with the slot pane only: a home for an agent pane in the UI
/// window whose home is gone.
fn new_home(want: &Want) -> TmuxCmd {
    TmuxCmd::creating(["new-session", "-d"], &want.placeholder_cmd, slot_tag())
}

/// The commands that make the invariants of 4.2 true and satisfy `want`.
/// The caller applies them, reads a new snapshot and calls `plan` again until
/// the result is empty. A usual `show` needs one call.
pub fn plan(snap: &Snapshot, want: &Want) -> Vec<TmuxCmd> {
    let mut cmds = Vec::new();

    // A dead pane (remain-on-exit) is a stopped pane.
    for pane in snap.panes.iter().filter(|p| p.dead) {
        match pane.role {
            Some(Role::Sidebar) => cmds.push(TmuxCmd::new([
                "respawn-pane",
                "-k",
                "-t",
                &pane.id,
                &want.sidebar_cmd,
            ])),
            Some(Role::Slot) => cmds.push(TmuxCmd::kill_pane(&pane.id)),
            None if pane.agent.is_some() => cmds.push(TmuxCmd::kill_pane(&pane.id)),
            None => {}
        }
    }
    cmds.extend(evict_workmux(snap));
    if !cmds.is_empty() {
        return cmds;
    }

    let Some(ui) = snap.ui() else {
        // No UI window: a slot pane has no function.
        return snap.slots().map(|p| TmuxCmd::kill_pane(&p.id)).collect();
    };

    let width = want.sidebar_width.columns(ui.window_width);
    let Some(sidebar) = ui.sidebar else {
        // The sidebar pane is gone: make it again at the left of the window.
        return ui
            .others
            .first()
            .map(|first| {
                TmuxCmd::creating(
                    [
                        "split-window",
                        "-d",
                        "-h",
                        "-b",
                        "-f",
                        "-l",
                        &width.to_string(),
                        "-t",
                        &first.id,
                    ],
                    &want.sidebar_cmd,
                    vec![Tag::pane(options::ROLE, options::ROLE_SIDEBAR)],
                )
            })
            .into_iter()
            .collect();
    };
    let stand_in = snap.stand_in();
    let target = target(snap, want);

    if want.slot_tty.is_some() {
        // The slot is a terminal: each agent pane is at home, and the UI
        // window has the sidebar only, at the width of its terminal.
        if let Some(agent) = ui.others.iter().find(|p| p.is_agent()) {
            cmds.push(match stand_in {
                Some(stand_in) => TmuxCmd::swap(&stand_in.id, &agent.id),
                None => new_home(want),
            });
            return cmds;
        }
        cmds.extend(snap.slots().map(|p| TmuxCmd::kill_pane(&p.id)));
        cmds.extend(client_cmds(snap, want));
        cmds.extend(size_cmds(snap, None, true));
        return cmds;
    }
    let width_ok = sidebar.width == width || ui.window_width <= width + 1;

    let slot = match ui.others.as_slice() {
        [] => {
            // The pane in the slot is gone: the slot pane was killed, or the
            // agent on view stopped. Then the stand-in keeps a session with
            // no agent. Make a new slot pane; the next plan puts the agent
            // into it.
            cmds.extend(snap.slots().map(|p| TmuxCmd::kill_pane(&p.id)));
            let mut args = vec!["split-window".to_string(), "-d".into(), "-h".into()];
            if ui.window_width > width + 2 {
                args.extend(["-l".to_string(), (ui.window_width - width - 1).to_string()]);
            }
            args.extend(["-t".to_string(), sidebar.id.clone()]);
            cmds.push(TmuxCmd::creating(args, &want.placeholder_cmd, slot_tag()));
            return cmds;
        }
        [slot] => *slot,
        // More panes: the user split the window. Leave it; the sidebar shows
        // a warning.
        _ => return cmds,
    };

    if slot.is_agent() {
        // An agent is on view. The stand-in has its place at home.
        let Some(stand_in) = stand_in else {
            // The home is gone. Make one, so that the agent can go out of
            // the slot.
            cmds.push(new_home(want));
            return cmds;
        };
        cmds.extend(
            snap.slots()
                .filter(|p| p.id != stand_in.id)
                .map(|p| TmuxCmd::kill_pane(&p.id)),
        );
        match (&want.show, target) {
            // The new agent goes into the slot first: the UI window never
            // shows the placeholder. Then the old agent goes home.
            (Show::Agent { .. }, Some(agent)) if agent.id != slot.id => {
                cmds.push(TmuxCmd::swap(&agent.id, &slot.id));
                cmds.push(TmuxCmd::swap(&slot.id, &stand_in.id));
            }
            (Show::Nothing { only }, _)
                if only
                    .as_ref()
                    .is_none_or(|id| slot.agent.as_ref() == Some(id)) =>
            {
                cmds.push(TmuxCmd::swap(&stand_in.id, &slot.id));
            }
            _ => {}
        }
    } else if slot.is_slot() {
        cmds.extend(
            snap.slots()
                .filter(|p| p.id != slot.id)
                .map(|p| TmuxCmd::kill_pane(&p.id)),
        );
        if let Some(agent) = target {
            cmds.push(TmuxCmd::swap(&agent.id, &slot.id));
        }
    } else {
        // An unknown pane is in the slot. Leave it.
        if !width_ok {
            cmds.push(TmuxCmd::resize_width(&sidebar.id, width));
        }
        return cmds;
    }
    // `swap-pane -d` keeps the active position of a window.
    if let (Show::Agent { focus: true, .. }, Some(agent)) = (&want.show, target)
        && !slot.active
    {
        cmds.push(TmuxCmd::select_pane(&agent.id));
    }

    if !width_ok {
        cmds.push(TmuxCmd::resize_width(&sidebar.id, width));
    }
    // The size of the slot is correct only while a terminal shows the UI.
    let cell =
        (width_ok && snap.session_clients(ui.session_id) > 0).then_some((slot.width, slot.height));
    cmds.extend(size_cmds(snap, cell, false));
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::snapshot::fixture::*;

    const A: &str = "claude:/home/u/a";
    const B: &str = "pi:/home/u/b";

    fn want(show: Show) -> Want {
        Want {
            show,
            sidebar_width: Width {
                percent: crate::config::Percent::try_from(serde_yaml::Value::from("16%")).unwrap(),
                min: 10,
                max: 60,
            },
            sidebar_cmd: "SIDEBAR".to_string(),
            placeholder_cmd: "PLACEHOLDER".to_string(),
            slot_tty: None,
        }
    }

    fn show(id: &str, focus: bool) -> Want {
        want(Show::Agent {
            id: AgentId::parse(id).unwrap(),
            focus,
        })
    }

    fn snap(panes: Vec<Pane>) -> Snapshot {
        Snapshot {
            panes,
            ..Default::default()
        }
    }

    fn args(cmds: &[TmuxCmd]) -> Vec<String> {
        cmds.iter().map(|c| c.args.join(" ")).collect()
    }

    fn with_client(mut snap: Snapshot, client: crate::tmux::snapshot::Client) -> Snapshot {
        snap.clients.push(client);
        snap
    }

    /// Sidebar + the slot pane with the placeholder text, agents A and B.
    fn idle() -> Snapshot {
        snap(vec![
            sidebar("%1"),
            slot("%2"),
            agent("%3", "$a", A),
            agent("%4", "$b", B),
        ])
    }

    /// The pane of A is in the UI window. The slot pane has its place.
    fn a_on_view() -> Snapshot {
        snap(vec![
            sidebar("%1"),
            in_ui(agent("%3", "$a", A)),
            stand_in("%2", "$a"),
            agent("%4", "$b", B),
        ])
    }

    #[test]
    fn stable_state_needs_no_command() {
        assert!(plan(&idle(), &want(Show::Keep)).is_empty());
        assert!(plan(&a_on_view(), &want(Show::Keep)).is_empty());
        assert!(plan(&a_on_view(), &show(A, false)).is_empty());
    }

    #[test]
    fn show_with_an_empty_slot_is_one_swap() {
        assert_eq!(
            args(&plan(&idle(), &show(B, false))),
            ["swap-pane -d -s %4 -t %2"]
        );
    }

    #[test]
    fn show_with_an_agent_on_view_puts_the_new_agent_in_first() {
        // B takes the place of A in the UI window, then A goes home.
        assert_eq!(
            args(&plan(&a_on_view(), &show(B, false))),
            ["swap-pane -d -s %4 -t %3", "swap-pane -d -s %3 -t %2"]
        );
    }

    #[test]
    fn a_terminal_on_a_home_session_changes_nothing() {
        let snap = with_client(a_on_view(), client("$a"));
        assert!(plan(&snap, &want(Show::Keep)).is_empty());
        assert!(plan(&snap, &show(A, false)).is_empty());
        let snap = with_client(a_on_view(), client("$b"));
        assert_eq!(
            args(&plan(&snap, &show(B, false))),
            ["swap-pane -d -s %4 -t %3", "swap-pane -d -s %3 -t %2"]
        );
    }

    #[test]
    fn show_nothing_sends_the_agent_home() {
        assert_eq!(
            args(&plan(&a_on_view(), &want(Show::Nothing { only: None }))),
            ["swap-pane -d -s %2 -t %3"]
        );
        let this = Show::Nothing {
            only: Some(AgentId::parse(A).unwrap()),
        };
        assert_eq!(
            args(&plan(&a_on_view(), &want(this))),
            ["swap-pane -d -s %2 -t %3"]
        );
        let other = Show::Nothing {
            only: Some(AgentId::parse(B).unwrap()),
        };
        assert!(plan(&a_on_view(), &want(other)).is_empty());
        assert!(plan(&idle(), &want(Show::Nothing { only: None })).is_empty());
    }

    #[test]
    fn focus_selects_the_agent_when_the_sidebar_is_active() {
        assert_eq!(
            args(&plan(&idle(), &show(B, true))),
            ["swap-pane -d -s %4 -t %2", "select-pane -t %4"]
        );
        assert_eq!(
            args(&plan(&a_on_view(), &show(A, true))),
            ["select-pane -t %3"]
        );
        let mut active = a_on_view();
        active.panes[1].active = true;
        assert!(plan(&active, &show(A, true)).is_empty());
        // The slot position is active: the new agent gets it with the swap.
        assert_eq!(
            args(&plan(&active, &show(B, true))),
            ["swap-pane -d -s %4 -t %3", "swap-pane -d -s %3 -t %2"]
        );
    }

    #[test]
    fn show_of_an_unknown_agent_does_nothing() {
        assert!(plan(&idle(), &show("pi:/nowhere", true)).is_empty());
    }

    #[test]
    fn missing_slot_pane_is_made_again() {
        let s = snap(vec![sidebar("%1"), agent("%3", "$a", A)]);
        let cmds = plan(&s, &show(A, false));
        assert_eq!(
            args(&cmds),
            ["split-window -d -h -l 167 -t %1 -P -F #{pane_id} PLACEHOLDER"]
        );
        assert_eq!(cmds[0].tags, slot_tag());
    }

    /// The agent on view stopped: its pane is gone from the UI window, and
    /// the stand-in keeps the home session.
    #[test]
    fn the_stand_in_of_a_stopped_agent_is_removed() {
        let s = snap(vec![
            sidebar("%1"),
            stand_in("%2", "$a"),
            agent("%4", "$b", B),
        ]);
        assert_eq!(
            args(&plan(&s, &want(Show::Keep))),
            [
                "kill-pane -t %2",
                "split-window -d -h -l 167 -t %1 -P -F #{pane_id} PLACEHOLDER"
            ]
        );
    }

    #[test]
    fn an_agent_on_view_with_no_home_gets_one() {
        let s = snap(vec![sidebar("%1"), in_ui(agent("%3", "$a", A))]);
        let cmds = plan(&s, &want(Show::Keep));
        assert_eq!(args(&cmds), ["new-session -d -P -F #{pane_id} PLACEHOLDER"]);
        assert_eq!(cmds[0].tags, slot_tag());
    }

    #[test]
    fn a_second_slot_pane_is_killed() {
        let mut s = idle();
        s.panes.push(stand_in("%9", "$x"));
        assert_eq!(args(&plan(&s, &want(Show::Keep))), ["kill-pane -t %9"]);
        let mut s = a_on_view();
        s.panes.push(stand_in("%9", "$x"));
        assert_eq!(args(&plan(&s, &want(Show::Keep))), ["kill-pane -t %9"]);
    }

    #[test]
    fn wrong_sidebar_width_is_repaired() {
        let mut s = idle();
        s.panes[0].width = 50;
        assert_eq!(
            args(&plan(&s, &want(Show::Keep))),
            ["resize-pane -t %1 -x 32"]
        );
        // The width follows the window.
        for pane in &mut s.panes {
            pane.window_width = 300;
        }
        assert_eq!(
            args(&plan(&s, &want(Show::Keep))),
            ["resize-pane -t %1 -x 48"]
        );
        // A window that is too narrow is left alone.
        for pane in &mut s.panes {
            pane.window_width = 11;
        }
        assert!(plan(&s, &want(Show::Keep)).is_empty());
    }

    #[test]
    fn missing_sidebar_is_made_again() {
        let s = snap(vec![slot("%2")]);
        let cmds = plan(&s, &want(Show::Keep));
        assert_eq!(
            args(&cmds),
            ["split-window -d -h -b -f -l 32 -t %2 -P -F #{pane_id} SIDEBAR"]
        );
        assert_eq!(
            cmds[0].tags,
            vec![Tag::pane(options::ROLE, options::ROLE_SIDEBAR)]
        );
    }

    #[test]
    fn no_ui_window_removes_the_slot_pane() {
        let s = snap(vec![stand_in("%2", "$x"), agent("%4", "$b", B)]);
        assert_eq!(args(&plan(&s, &show(B, true))), ["kill-pane -t %2"]);
        let s = snap(vec![agent("%4", "$b", B)]);
        assert!(plan(&s, &show(B, true)).is_empty());
    }

    #[test]
    fn dead_panes_are_removed_first() {
        let mut s = a_on_view();
        s.panes[1].dead = true;
        s.panes[0].dead = true;
        assert_eq!(
            args(&plan(&s, &want(Show::Keep))),
            ["respawn-pane -k -t %1 SIDEBAR", "kill-pane -t %3"]
        );
    }

    /// A home window of 80 x 24, alone in its window.
    fn small(mut pane: Pane) -> Pane {
        (pane.width, pane.height) = (80, 24);
        (pane.window_width, pane.window_height) = (80, 24);
        pane
    }

    #[test]
    fn home_windows_get_the_size_of_the_slot() {
        // The slot pane is 167 x 50. A terminal shows the UI.
        let mut s = with_client(idle(), client("$ui"));
        s.panes[1].width = 167;
        s.panes[2] = small(s.panes[2].clone());
        s.panes[3] = small(s.panes[3].clone());
        assert_eq!(
            args(&plan(&s, &want(Show::Keep))),
            [
                "resize-window -t @$a -x 167 -y 50",
                "resize-window -t @$b -x 167 -y 50"
            ]
        );
        // With no terminal on the UI, the size of the slot has no meaning.
        let mut detached = s.clone();
        detached.clients.clear();
        assert!(plan(&detached, &want(Show::Keep)).is_empty());
        // A window that the user split is left.
        s.panes[2].width = 40;
        // A window with a terminal follows that terminal.
        s.clients.push(client("$b"));
        s.panes[3].window_manual = true;
        assert_eq!(
            args(&plan(&s, &want(Show::Keep))),
            ["set-option -w -u -t @$b window-size"]
        );
    }

    #[test]
    fn a_workmux_sidebar_is_removed_from_kmux_sessions() {
        let mut s = a_on_view();
        let mut in_ui_window = in_ui(pane("%7", "$ui", "@ui"));
        in_ui_window.workmux_sidebar = true;
        let mut at_home = pane("%8", "$b", "@$b");
        at_home.workmux_sidebar = true;
        let mut of_user = pane("%9", "$user", "@user");
        of_user.workmux_sidebar = true;
        s.panes.extend([in_ui_window, at_home, of_user]);
        s.workmux_optout = vec!["$1".to_string()];
        assert_eq!(
            args(&plan(&s, &show(B, false))),
            [
                "set-option -g @workmux_sidebar_optout_sessions $1 $a $b $ui",
                "kill-pane -t %7",
                "kill-pane -t %8"
            ]
        );
        // With the opt-out set and the panes gone, nothing is left to do.
        s.panes.retain(|p| p.id != "%7" && p.id != "%8");
        s.workmux_optout = ["$1", "$a", "$b", "$ui"].map(String::from).to_vec();
        assert!(plan(&s, &want(Show::Keep)).is_empty());
    }

    #[test]
    fn extra_panes_in_the_ui_window_are_left() {
        let mut s = idle();
        s.panes.push(in_ui(pane("%8", "$ui", "@ui")));
        assert!(plan(&s, &show(B, false)).is_empty());
    }

    const TTY: &str = "/dev/pts/term";

    /// `kmux slot` runs in the terminal `TTY`.
    fn split(mut want: Want) -> Want {
        want.slot_tty = Some(TTY.to_string());
        want
    }

    /// The sidebar only, agents A and B, `kmux slot` with no client.
    fn split_idle() -> Snapshot {
        let mut s = snap(vec![
            sidebar("%1"),
            agent("%3", "$a", A),
            agent("%4", "$b", B),
        ]);
        s.slot_tty = Some(TTY.to_string());
        s
    }

    /// The client of the terminal `TTY` on a session.
    fn term(session: &str) -> crate::tmux::snapshot::Client {
        crate::tmux::snapshot::Client {
            name: TTY.to_string(),
            tty: TTY.to_string(),
            session_id: session.to_string(),
        }
    }

    #[test]
    fn a_slot_terminal_sends_the_agent_home_and_removes_the_slot_pane() {
        let mut s = a_on_view();
        s.slot_tty = Some(TTY.to_string());
        let show_a = split(show(A, false));
        assert_eq!(args(&plan(&s, &show_a)), ["swap-pane -d -s %2 -t %3"]);
        // The terminal attaches after the agent is at home.
        assert_eq!(attach_request(&s, &show_a), None);
        let mut s = idle();
        s.slot_tty = Some(TTY.to_string());
        assert_eq!(args(&plan(&s, &show_a)), ["kill-pane -t %2"]);
        assert_eq!(attach_request(&s, &show_a), Some("%3"));
        // The sidebar has the width of its terminal: no resize.
        let mut s = split_idle();
        s.panes[0].width = 200;
        assert!(plan(&s, &split(want(Show::Keep))).is_empty());
        // A home window follows the terminal.
        s.panes[1].window_manual = true;
        assert_eq!(
            args(&plan(&s, &split(want(Show::Keep)))),
            ["set-option -w -u -t @$a window-size"]
        );
    }

    #[test]
    fn a_slot_terminal_with_no_client_gets_an_attach_request() {
        let s = split_idle();
        let show_b = split(show(B, true));
        assert!(plan(&s, &show_b).is_empty());
        assert_eq!(attach_request(&s, &show_b), Some("%4"));
        assert_eq!(attach_request(&s, &split(want(Show::Keep))), None);
        assert_eq!(attach_request(&s, &split(show("pi:/nowhere", false))), None);
        // With a client, tmux moves it.
        let s = with_client(split_idle(), term("$a"));
        assert_eq!(attach_request(&s, &show_b), None);
        assert_eq!(
            args(&plan(&s, &show_b)),
            [format!("switch-client -c {TTY} -t %4")]
        );
        assert_eq!(select_shown(&s, &show_b), None);
        // In the session already: its current window can be a different one.
        let show_a = split(show(A, true));
        assert!(plan(&s, &show_a).is_empty());
        assert_eq!(
            args(select_shown(&s, &show_a).as_slice()),
            [format!("switch-client -c {TTY} -t %3")]
        );
        assert_eq!(select_shown(&s, &split(want(Show::Keep))), None);
        // With no slot terminal, there is no request.
        assert_eq!(attach_request(&idle(), &show(B, false)), None);
    }

    #[test]
    fn a_slot_terminal_shows_agents_only() {
        let s = with_client(split_idle(), term("$a"));
        assert!(plan(&s, &split(want(Show::Keep))).is_empty());
        assert_eq!(
            args(&plan(&s, &split(want(Show::Nothing { only: None })))),
            [format!("detach-client -t {TTY}")]
        );
        let s = with_client(split_idle(), term("$ui"));
        assert_eq!(
            args(&plan(&s, &split(want(Show::Keep)))),
            [format!("detach-client -t {TTY}")]
        );
    }
}
