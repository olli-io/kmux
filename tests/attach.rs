//! Milestone 6: attach from a different terminal (5.4), the `a` picker.

mod common;
use common::Env;

#[test]
fn attach_takes_the_agent_out_of_the_slot() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar().id;
    let home = env.pane_of(&a);
    env.ok(&["show", &a]);
    assert_eq!(env.on_view(), a);

    // A different terminal attaches while the slot shows the agent: the
    // agent goes home, and the terminal shows it.
    let dir = env.project("alpha");
    env.terminal(&format!("attach claude '{}'", dir.display()));
    env.wait("the terminal is on the home session", || {
        env.clients(&home.session_id) == 1
    });
    assert_eq!(env.on_view(), "");
    let now = env.pane_of(&a);
    assert_eq!(now.id, home.id);
    assert_eq!(now.session_id, home.session_id);
    env.assert_agents_at_home();
    // The sidebar shows a mark on the agent.
    env.wait("the mark", || env.capture(&sidebar).contains("[T]"));
    assert_eq!(env.agent_field(&a, "external_clients"), 1);

    // The user selects the agent in the sidebar: it comes into the slot,
    // and the terminal shows the slot pane.
    env.keys(&sidebar, &["Enter"]);
    env.wait("the agent is in the slot", || env.on_view() == a);
    env.wait("the slot has the focus", || {
        env.slot().is_some_and(|p| p.active)
    });
    assert_eq!(env.clients(&home.session_id), 1);
    assert_eq!(env.agent_field(&a, "external_clients"), 1);
}

#[test]
fn a_tmux_client_on_the_home_session_sees_the_slot_pane() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    let b = env.agent("pi", "beta");
    env.open_ui();
    let home = env.pane_of(&a);
    env.ok(&["show", &a]);

    // A terminal attaches with tmux, not with kmux: the agent stays on view.
    let attach = format!(
        "env -u TMUX -u TMUX_PANE tmux -S '{}' attach -t '{}'",
        env.socket.display(),
        home.session_id
    );
    let terminal = env.tmux(&[
        "new-window",
        "-d",
        "-t",
        "base:",
        "-P",
        "-F",
        "#{pane_id}",
        &attach,
    ]);
    env.wait("the terminal is on the home session", || {
        env.clients(&home.session_id) == 1
    });
    env.wait("the daemon has the terminal", || {
        env.agent_field(&a, "external_clients") == 1
    });
    assert_eq!(env.on_view(), a);
    env.wait("the text of the slot pane", || {
        env.capture(terminal.trim())
            .contains("This agent is in the kmux window")
    });

    // The slot goes to a different agent: the terminal has the agent again.
    env.ok(&["show", &b]);
    assert_eq!(env.on_view(), b);
    assert_eq!(env.clients(&home.session_id), 1);
    assert_eq!(env.pane_of(&a).session_id, home.session_id);
    env.ok(&["show", &a]);
    assert_eq!(env.on_view(), a);
    assert_eq!(env.pane_of(&a).id, home.id);
    env.assert_agents_at_home();
}

#[test]
fn attach_to_an_unknown_agent_is_an_error() {
    let env = Env::new();
    let dir = env.project("alpha");
    let out = env.kmux(&["attach", "pi", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no agent"));
}

#[test]
fn a_opens_a_picker_that_starts_an_agent() {
    let env = Env::new();
    env.project("alpha");
    let dir = env.project("zzqq-beta");
    // With no agent, the slot has a picker of its own.
    env.agent("claude", "gamma");
    let terminal = env.open_ui();
    let sidebar = env.sidebar().id;

    env.keys(&sidebar, &["a"]);
    // The picker is in the slot, which has the focus: its keys go through
    // the terminal.
    env.wait("the directory list", || {
        let text = env.capture(&terminal);
        text.contains("filter:") && text.contains("alpha") && text.contains("zzqq-beta")
    });
    env.keys(&terminal, &["z", "z", "q", "q"]);
    env.wait("the filter", || {
        !env.capture(&terminal).contains("projects/alpha")
    });
    env.keys(&terminal, &["Tab"]);
    env.wait("the kind list", || env.capture(&terminal).contains("3 pi"));
    env.keys(&terminal, &["3"]);

    let id = format!("pi:{}", dir.display());
    env.wait("the new agent is in the slot", || env.on_view() == id);
    env.wait("the picker is closed", || {
        !env.capture(&terminal).contains("agent for")
    });
}

#[test]
fn esc_in_the_picker_puts_the_agent_back() {
    let env = Env::new();
    env.project("alpha");
    let id = env.agent("claude", "gamma");
    let terminal = env.open_ui_as_user();
    assert_eq!(env.on_view(), id);

    env.keys(&env.sidebar().id, &["a"]);
    env.wait("the picker in the slot", || {
        env.slot().is_some_and(|p| p.role == "slot") && env.capture(&terminal).contains("filter:")
    });
    env.keys(&terminal, &["Escape"]);
    env.wait("the agent is in the slot again", || env.on_view() == id);
    env.wait("the picker is closed", || {
        !env.capture(&terminal).contains("filter:")
    });
}
