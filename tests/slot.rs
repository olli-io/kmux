//! Milestone 3: show an agent, repair the UI window.

mod common;
use common::Env;

/// The invariants of section 4.2.
fn assert_invariants(env: &Env) {
    let panes = env.panes();
    let ui: Vec<_> = panes.iter().filter(|p| p.ui).collect();
    assert_eq!(ui.len(), 2, "the UI window has two panes: {panes:#?}");
    assert_eq!(ui.iter().filter(|p| p.role == "sidebar").count(), 1);
    // The slot has the slot pane, or the pane of the agent on view.
    let in_slot = ui.iter().find(|p| p.role != "sidebar").unwrap();
    assert!(
        in_slot.role == "slot" || !in_slot.agent.is_empty(),
        "{panes:#?}"
    );
    let slots = panes.iter().filter(|p| p.role == "slot").count();
    assert_eq!(slots, 1, "one slot pane: {panes:#?}");
    // kmux makes no session but the UI session and the home sessions. The
    // home session of the agent on view has the slot pane.
    for pane in panes.iter().filter(|p| !p.ui && p.session != "base") {
        assert!(!pane.agent.is_empty() || pane.role == "slot", "{panes:#?}");
    }
    env.assert_agents_at_home();
    assert_eq!(env.sidebar().width, 56);
}

/// The daemon writes its log on a different thread: wait for the first line.
fn writes_since(env: &Env, mark: usize) -> Vec<String> {
    env.wait("a tmux write in the log", || env.tmux_writes().len() > mark);
    env.tmux_writes()[mark..].to_vec()
}

#[test]
fn show_swaps_the_agent_pane_into_the_slot() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    let b = env.agent("pi", "b");
    env.open_ui();
    assert_invariants(&env);
    let home_a = env.pane_of(&a);
    let home_b = env.pane_of(&b);

    // The slot is empty: one `swap-pane`.
    let mark = env.tmux_writes().len();
    env.ok(&["show", &a]);
    assert_eq!(env.on_view(), a);
    let writes = writes_since(&env, mark);
    assert_eq!(writes.len(), 1, "{writes:#?}");
    assert!(writes[0].contains("swap-pane"), "{writes:#?}");
    assert_invariants(&env);
    // The slot pane has the place of A in its home session.
    let stand_in = env.panes().into_iter().find(|p| p.role == "slot").unwrap();
    assert_eq!(stand_in.session_id, home_a.session_id);

    // The slot has A: one invocation, and B comes in before A goes home.
    let mark = env.tmux_writes().len();
    env.ok(&["show", &b]);
    assert_eq!(env.on_view(), b);
    let writes = writes_since(&env, mark);
    assert_eq!(writes.len(), 1, "{writes:#?}");
    assert_eq!(writes[0].matches("swap-pane").count(), 2, "{writes:#?}");
    assert_invariants(&env);

    // next / prev go through the agents.
    env.ok(&["show", "next"]);
    assert_eq!(env.on_view(), a);
    env.ok(&["show", "prev"]);
    assert_eq!(env.on_view(), b);
    assert_eq!(env.snapshot()["on_view"], b.as_str());
    assert_invariants(&env);

    // An agent that is not on view is where `kmux new` made it.
    env.hide();
    env.wait("the empty slot", || env.on_view().is_empty());
    for home in [home_a, home_b] {
        let now = env.pane_of(&home.agent);
        assert_eq!(now.session_id, home.session_id);
        assert_eq!(now.window, home.window);
        assert_eq!(now.id, home.id);
    }
}

/// An agent pane that comes into the slot has the size of the slot already:
/// its program does not draw again.
#[test]
fn a_home_window_has_the_size_of_the_slot() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    env.open_ui();
    let size = |pane: &str| {
        env.tmux(&[
            "display-message",
            "-p",
            "-t",
            pane,
            "#{pane_width}x#{pane_height}",
        ])
    };
    let slot = env.slot().unwrap().id;
    let home = env.pane_of(&a).id;
    env.wait("the home window has the size of the slot", || {
        size(&home) == size(&slot)
    });
    let before = size(&home);
    env.ok(&["show", &a]);
    assert_eq!(size(&home), before);
}

#[test]
fn the_slot_shows_the_content_of_the_agent_pane() {
    let env = Env::with_agent_command("echo agent-in-$PWD; sleep 100000");
    let a = env.agent("claude", "alpha");
    env.open_ui_as_user();
    assert_eq!(env.on_view(), a);
    let slot = env.slot().unwrap().id;
    env.wait("the agent text in the slot", || {
        env.capture(&slot).contains("projects/alpha")
    });
}

#[test]
fn invariants_hold_after_the_agent_on_view_stops() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    let b = env.agent("pi", "b");
    env.open_ui();
    env.ok(&["show", &a]);

    // A different agent exists: it comes into the slot.
    env.tmux(&["kill-pane", "-t", &env.pane_of(&a).id]);
    env.wait("the other agent is in the slot", || env.on_view() == b);
    env.wait("the sidebar width", || env.sidebar().width == 56);
    assert_invariants(&env);
    // tmux removed the empty home session.
    assert!(env.panes().iter().all(|p| p.agent != a));
    assert_eq!(env.ok(&["ls"]).lines().count(), 1);

    // No agent is left: the slot shows the picker, with the focus.
    env.tmux(&["kill-pane", "-t", &env.pane_of(&b).id]);
    env.wait("the picker", || {
        env.slot()
            .is_some_and(|p| p.active && env.capture(&p.id).contains("filter:"))
    });
    env.wait("the sidebar width", || env.sidebar().width == 56);
    assert_invariants(&env);
    assert_eq!(
        env.panes().iter().filter(|p| p.session != "base").count(),
        2
    );
}

#[test]
fn open_shows_the_first_agent_and_the_picker_with_no_agent() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    env.agent("pi", "b");
    env.open_ui_as_user();
    assert_eq!(env.on_view(), a, "the first agent of the list");
    assert!(env.sidebar().active, "the focus stays in the sidebar");
    assert_invariants(&env);

    // No agent: the slot pane is the picker. It starts an agent, and shows
    // it again after that agent stops.
    let empty = Env::new();
    let dir = empty.project("zzqq-beta");
    empty.open_ui_as_user();
    assert_eq!(empty.on_view(), "");
    let slot = empty.slot().unwrap().id;
    empty.wait("the picker", || {
        empty.slot().is_some_and(|p| p.active) && empty.capture(&slot).contains("zzqq-beta")
    });
    assert_invariants(&empty);
    // `Esc` does not close it.
    empty.keys(&slot, &["z", "z", "Escape"]);
    empty.wait("the picker with no filter", || {
        let text = empty.capture(&slot);
        text.contains("filter:") && !text.contains("filter: zz")
    });
    empty.keys(&slot, &["z", "z", "q", "q"]);
    empty.wait("the filter", || {
        empty.capture(&slot).contains("filter: zzqq")
    });
    empty.keys(&slot, &["Enter"]);
    let id = format!("claude:{}", dir.display());
    empty.wait("the new agent is in the slot", || empty.on_view() == id);
    empty.wait("the stand-in text", || {
        empty
            .capture(&slot)
            .contains("This agent is in the kmux window")
    });
    assert_invariants(&empty);

    empty.tmux(&["kill-pane", "-t", &empty.pane_of(&id).id]);
    empty.wait("the picker again", || {
        empty
            .slot()
            .is_some_and(|p| p.active && empty.capture(&p.id).contains("filter:"))
    });
    assert_invariants(&empty);
}

/// workmux in its global mode adds its sidebar pane to each new session.
#[test]
fn a_workmux_sidebar_is_removed_from_kmux_sessions() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    env.open_ui_as_user();
    let intruder = |target: &str| {
        let id = env.tmux(&[
            "split-window",
            "-d",
            "-h",
            "-b",
            "-f",
            "-t",
            target,
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 100000",
        ]);
        env.tmux(&[
            "set-option",
            "-p",
            "-t",
            id.trim(),
            "@workmux_role",
            "sidebar",
        ]);
        id.trim().to_string()
    };
    let in_ui = intruder(&env.sidebar().id);
    let at_home = intruder(&env.pane_of(&a).id);
    let of_user = intruder("base:0");

    env.ok(&["show", &a]);
    env.wait("the workmux sidebars are gone", || {
        env.panes().iter().all(|p| p.id != in_ui && p.id != at_home)
    });
    env.wait("the sidebar width", || env.sidebar().width == 56);
    assert_invariants(&env);
    assert!(
        env.panes().iter().any(|p| p.id == of_user),
        "a session of the user is not changed"
    );
    let optout = env.tmux(&["show-options", "-gqv", "@workmux_sidebar_optout_sessions"]);
    assert!(optout.contains(&env.sidebar().session_id), "{optout}");
    assert!(
        !optout.contains(
            &env.panes()
                .into_iter()
                .find(|p| p.id == of_user)
                .unwrap()
                .session_id
        )
    );
}

#[test]
fn invariants_hold_after_the_slot_pane_is_killed() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    env.open_ui();

    // The slot is empty.
    let old = env.slot().unwrap().id;
    env.tmux(&["kill-pane", "-t", &old]);
    env.wait("a new slot pane", || {
        env.slot().is_some_and(|p| p.role == "slot" && p.id != old)
    });
    env.wait("the sidebar width", || env.sidebar().width == 56);
    assert_invariants(&env);

    // An agent is on view and the slot pane in its home session is killed:
    // the agent continues and gets a new home.
    env.ok(&["show", &a]);
    let old = env.panes().into_iter().find(|p| p.role == "slot").unwrap();
    assert!(!old.ui);
    env.tmux(&["kill-pane", "-t", &old.id]);
    env.wait("a new slot pane", || {
        env.panes()
            .iter()
            .any(|p| p.role == "slot" && p.id != old.id)
    });
    assert_invariants(&env);
    assert_eq!(env.on_view(), a);
    assert_eq!(env.ok(&["ls"]).lines().count(), 1);
    env.hide();
    env.wait("the empty slot", || env.on_view().is_empty());
    assert_invariants(&env);
    env.ok(&["show", &a]);
    assert_eq!(env.on_view(), a);
}

#[test]
fn invariants_hold_after_the_window_is_resized() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    let terminal = env.open_ui();
    env.ok(&["show", &a]);
    // Resize the terminal of the client: the UI window follows.
    let window = env.tmux(&["display-message", "-p", "-t", &terminal, "#{window_id}"]);
    env.tmux(&[
        "resize-window",
        "-t",
        window.trim(),
        "-x",
        "120",
        "-y",
        "40",
    ]);
    env.wait("the window is 120 columns", || {
        env.ui_panes().iter().map(|p| p.width).sum::<u16>() == 119
    });
    env.wait("the sidebar width", || env.sidebar().width == 56);
    assert_invariants(&env);
    assert_eq!(env.on_view(), a);
}

#[test]
fn the_sidebar_pane_is_made_again() {
    let env = Env::new();
    env.agent("claude", "a");
    env.open_ui();
    let old = env.sidebar().id;
    env.tmux(&["kill-pane", "-t", &old]);
    env.wait("a new sidebar", || {
        env.ui_panes()
            .iter()
            .any(|p| p.role == "sidebar" && p.id != old)
    });
    env.wait("the sidebar width", || env.sidebar().width == 56);
    assert_invariants(&env);
    // The sidebar is the left pane.
    let left = env.tmux(&[
        "display-message",
        "-p",
        "-t",
        &env.sidebar().id,
        "#{pane_left}",
    ]);
    assert_eq!(left.trim(), "0");
}

#[test]
fn hide_and_a_second_pane_in_a_home_session() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    env.open_ui();
    env.ok(&["show", &a]);
    let mut wire = env.connect();
    wire.send(r#"{"v":4,"type":"hide"}"#);
    assert_eq!(wire.recv()["type"], "ok");
    env.wait("the empty slot", || env.on_view().is_empty());
    env.wait("no agent on view", || env.snapshot()["on_view"].is_null());
    env.wait("the placeholder text", || {
        env.capture(&env.slot().unwrap().id)
            .contains("No agent on view")
    });
    assert_invariants(&env);

    // A home session belongs to the user: a second window is not changed
    // and gives no warning.
    let home = env.pane_of(&a).session_id;
    env.tmux(&[
        "new-window",
        "-d",
        "-t",
        &format!("{home}:"),
        "sleep 100000",
    ]);
    env.ok(&["show", &a]);
    assert_eq!(env.on_view(), a);
    assert_eq!(
        env.panes().iter().filter(|p| p.session_id == home).count(),
        2
    );
    assert_eq!(env.snapshot()["warnings"].as_array().unwrap().len(), 0);
}

/// The agent that the tmux client in the pane `terminal` shows, or an empty
/// string.
fn shown_in(env: &Env, terminal: &str) -> String {
    let tty = env.tmux(&["display-message", "-p", "-t", terminal, "#{pane_tty}"]);
    let session = env
        .tmux(&["list-clients", "-F", "#{client_tty}\t#{session_id}"])
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(client, _)| *client == tty.trim())
        .map(|(_, session)| session.to_string());
    env.panes()
        .into_iter()
        .find(|p| Some(&p.session_id) == session.as_ref() && !p.agent.is_empty())
        .map(|p| p.agent)
        .unwrap_or_default()
}

#[test]
fn a_slot_terminal_replaces_the_slot_pane() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    let b = env.agent("pi", "b");
    env.open_ui_as_user();
    let first = env.on_view();
    let other = if first == a { b.clone() } else { a.clone() };

    // `kmux slot` in a terminal: the slot pane goes, the terminal shows the
    // agent that was on view.
    let terminal = env.terminal("slot");
    env.wait("the agent in the terminal", || {
        shown_in(&env, &terminal) == first
    });
    env.wait("no slot pane", || env.ui_panes().len() == 1);
    assert_eq!(env.sidebar().role, "sidebar");
    assert_eq!(env.snapshot()["on_view"], first.as_str());
    env.assert_agents_at_home();

    // A change of agent is one `switch-client` on the same client.
    let mark = env.tmux_writes().len();
    env.ok(&["show", &other]);
    assert_eq!(shown_in(&env, &terminal), other);
    let writes = writes_since(&env, mark);
    assert_eq!(writes.len(), 1, "{writes:#?}");
    assert!(writes[0].contains("switch-client"), "{writes:#?}");
    assert_eq!(env.snapshot()["on_view"], other.as_str());
    assert_eq!(env.agent_field(&other, "external_clients"), 0);

    // The agent on view stops: the terminal gets a new client on the agent
    // that is left.
    env.tmux(&["kill-pane", "-t", &env.pane_of(&other).id]);
    env.wait("the agent that is left", || {
        shown_in(&env, &terminal) == first
    });

    // No agent on view: the placeholder text. Then a client again.
    env.hide();
    env.wait("the placeholder text", || {
        env.capture(&terminal).contains("No agent on view")
    });
    env.ok(&["show", &first]);
    assert_eq!(shown_in(&env, &terminal), first);
    assert_eq!(env.ui_panes().len(), 1);

    // `kmux slot` stops: the UI window gets its slot pane again.
    env.hide();
    env.wait("the placeholder text", || {
        env.capture(&terminal).contains("No agent on view")
    });
    env.keys(&terminal, &["q"]);
    env.wait("the slot pane", || {
        env.slot().is_some_and(|p| p.role == "slot")
    });
    assert_invariants(&env);
}

#[test]
fn a_slot_terminal_shows_the_picker_with_no_agent() {
    let env = Env::new();
    let dir = env.project("zzqq-beta");
    env.open_ui_as_user();
    let terminal = env.terminal("slot");
    env.wait("the picker", || {
        env.capture(&terminal).contains("zzqq-beta")
    });

    // The picker starts an agent: the terminal gets a client on it.
    env.keys(&terminal, &["z", "z", "q", "q"]);
    env.wait("the filter", || {
        env.capture(&terminal).contains("filter: zzqq")
    });
    let mark = env.log().matches("did not attach").count();
    env.keys(&terminal, &["Enter"]);
    let id = format!("claude:{}", dir.display());
    env.wait("the agent in the terminal", || {
        shown_in(&env, &terminal) == id
    });
    assert_eq!(env.log().matches("did not attach").count(), mark);

    // The last agent stops: the picker again. `Ctrl+c` stops `kmux slot`.
    env.tmux(&["kill-pane", "-t", &env.pane_of(&id).id]);
    env.wait("the picker again", || {
        env.capture(&terminal).contains("filter:")
    });
    env.keys(&terminal, &["C-c"]);
    env.wait("the slot pane", || {
        env.slot().is_some_and(|p| p.role == "slot")
    });
}

#[test]
fn a_slot_terminal_shows_the_picker_of_the_sidebar() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    env.open_ui_as_user();
    let terminal = env.terminal("slot");
    env.wait("the agent in the terminal", || {
        shown_in(&env, &terminal) == a
    });

    // `a` in the sidebar: the terminal has no client, and shows the picker.
    env.keys(&env.sidebar().id, &["a"]);
    env.wait("the picker", || env.capture(&terminal).contains("filter:"));
    assert!(shown_in(&env, &terminal).is_empty());
    assert_eq!(env.snapshot()["picker"], true);

    // `Esc`: the terminal gets a client on the agent again.
    let mark = env.log().matches("did not attach").count();
    env.keys(&terminal, &["Escape"]);
    env.wait("the agent in the terminal again", || {
        shown_in(&env, &terminal) == a
    });
    assert_eq!(env.snapshot()["picker"], false);
    assert_eq!(env.log().matches("did not attach").count(), mark);
}
