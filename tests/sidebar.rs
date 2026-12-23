//! Milestone 4: the sidebar lists agents, `Enter` shows one, no work with no events.

mod common;
use common::{Env, report};
use std::time::{Duration, Instant};

#[test]
fn the_sidebar_lists_agents_and_enter_shows_one() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    let b = env.agent("pi", "beta");
    env.open_ui();
    let sidebar = env.sidebar().id;
    env.wait("both tiles", || {
        let text = env.capture(&sidebar);
        text.contains("alpha") && text.contains("beta")
    });
    let text = env.capture(&sidebar);
    // The list is at the center of the pane.
    let lines: Vec<&str> = text.lines().skip_while(|l| l.trim().is_empty()).collect();
    // No status: the bar, on line two.
    assert!(lines[0].starts_with("────"), "{text}");
    assert!(lines[1].starts_with("█      alpha"), "{text}");
    assert!(lines[2].starts_with("█  ▐▌  claude"), "{text}");
    assert!(lines[2].trim_end().ends_with("  claude"), "{text}");
    assert!(lines[4].starts_with("────"), "{text}");
    assert!(lines[5].starts_with("█      beta"), "{text}");
    assert!(lines[6].trim_end().ends_with("  pi"), "{text}");

    // Enter: show the agent and focus the slot.
    env.keys(&sidebar, &["Enter"]);
    env.wait("alpha is in the slot", || env.on_view() == a);
    env.wait("the slot has the focus", || {
        env.slot().is_some_and(|p| p.active)
    });

    // `kmux show` shows the other agent, the focus stays where it is.
    env.tmux(&["select-pane", "-t", &sidebar]);
    env.ok(&["show", &b]);
    env.wait("beta is in the slot", || env.on_view() == b);
    assert!(env.sidebar().active);

    // The sidebar gets the focus again: the cursor goes to the agent on
    // view. `Enter` then shows that agent, thus the slot does not change.
    // The loss of the focus also moves the cursor: `k` comes after it.
    env.tmux(&["select-pane", "-t", &env.slot().unwrap().id]);
    std::thread::sleep(Duration::from_millis(300));
    env.keys(&sidebar, &["k"]);
    env.tmux(&["select-pane", "-t", &sidebar]);
    std::thread::sleep(Duration::from_millis(300));
    env.keys(&sidebar, &["Enter"]);
    env.wait("the slot has the focus", || {
        env.slot().is_some_and(|p| p.active)
    });
    assert_eq!(env.on_view(), b);

    // The sidebar loses the focus: the same.
    env.tmux(&["select-pane", "-t", &sidebar]);
    env.keys(&sidebar, &["k"]);
    env.tmux(&["select-pane", "-t", &env.slot().unwrap().id]);
    std::thread::sleep(Duration::from_millis(300));
    env.keys(&sidebar, &["Enter"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(env.on_view(), b);

    // `Enter` on the other agent: the cursor stays on it when the sidebar
    // loses the focus. A second `Enter` thus changes nothing.
    env.tmux(&["select-pane", "-t", &sidebar]);
    std::thread::sleep(Duration::from_millis(300));
    env.keys(&sidebar, &["k", "Enter"]);
    env.wait("alpha is in the slot", || env.on_view() == a);
    std::thread::sleep(Duration::from_millis(300));
    env.keys(&sidebar, &["Enter"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(env.on_view(), a);

    // ?: help.
    env.keys(&sidebar, &["?"]);
    env.wait("the help", || env.capture(&sidebar).contains("Focus"));
    env.keys(&sidebar, &["?"]);

    // `q` is no key: the terminal stays attached.
    let session = env.sidebar().session_id;
    env.keys(&sidebar, &["q"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(env.clients(&session), 1);
    assert_eq!(env.on_view(), a);
}

#[test]
fn x_stops_the_agent_after_a_confirmation() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar().id;
    env.wait("the tile", || env.capture(&sidebar).contains("alpha"));
    // Only an agent that works or waits gets the question.
    let out = env
        .kmux_cmd()
        .args(["status", "working"])
        .env("KMUX_AGENT", &a)
        .env("KMUX_STATUS_DIR", env.path("status"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    env.wait("status working", || {
        env.agent_field(&a, "status") == "working"
    });

    env.keys(&sidebar, &["x"]);
    env.wait("the question", || env.capture(&sidebar).contains("y/n"));
    env.keys(&sidebar, &["n"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(env.pane_of(&a).agent, a, "n keeps the agent");

    env.keys(&sidebar, &["x", "y"]);
    env.wait("the agent is gone", || {
        env.panes().iter().all(|p| p.agent != a)
    });
    env.wait("no tile", || env.capture(&sidebar).contains("no agents"));
}

#[test]
fn x_stops_an_agent_that_is_done_with_no_question() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar().id;
    env.wait("the tile", || env.capture(&sidebar).contains("alpha"));

    env.keys(&sidebar, &["x"]);
    env.wait("the agent is gone", || {
        env.panes().iter().all(|p| p.agent != a)
    });
}

#[test]
fn the_sidebar_shows_no_daemon_and_connects_again() {
    let env = Env::new();
    env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar().id;
    env.wait("the tile", || env.capture(&sidebar).contains("alpha"));
    env.ok(&["daemon", "stop"]);
    env.wait("no daemon", || env.capture(&sidebar).contains("no daemon"));
    env.ok(&["show", "next"]);
    env.wait("the tile is back", || {
        env.capture(&sidebar).contains("alpha")
    });
}

/// With no events, the daemon makes no tmux call but its one safety
/// observation each 5 s, and the sidebar and the placeholder start no
/// process. The git worker also starts processes: this test does not count
/// them.
#[test]
fn no_process_starts_with_no_events() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    env.open_ui();
    // The daemon reads the status file: that must not be an event.
    report(&env, &a, "done");
    env.wait("status done", || env.agent_field(&a, "status") == "done");
    std::thread::sleep(Duration::from_millis(500));

    let children = |pane: &str| {
        let pid = env.tmux(&["display-message", "-p", "-t", pane, "#{pane_pid}"]);
        let out = std::process::Command::new("pgrep")
            .args(["-P", pid.trim()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let sidebar = env.sidebar().id;
    // The shell of the slot pane has the placeholder as its child.
    let slot = env.slot().unwrap().id;
    let in_slot = children(&slot);
    let start = Instant::now();
    let before = env.tmux_calls();
    while start.elapsed() < Duration::from_secs(4) {
        assert_eq!(children(&sidebar), "", "the sidebar started a process");
        assert_eq!(children(&slot), in_slot, "the slot started a process");
        std::thread::sleep(Duration::from_millis(100));
    }
    let calls = env.tmux_calls() - before;
    let elapsed = start.elapsed();
    let limit = elapsed.as_secs() as usize / 5 + 1;
    assert!(
        calls <= limit,
        "{calls} tmux invocations in {elapsed:?} with no events"
    );
}

/// The git worker gives the diff statistics of the agent directory.
#[test]
fn the_tile_shows_git_changes() {
    let env = Env::new();
    let dir = env.project("alpha");
    let git = |args: &[&str]| {
        let mut cmd = std::process::Command::new("git");
        // A git hook sets `GIT_DIR` and others: they select a different repository.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(key);
            }
        }
        let output = cmd
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("-C")
            .arg(&dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "1\n2\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "first"]);
    std::fs::write(dir.join("a.txt"), "1\nx\ny\n").unwrap();

    let a = env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar().id;
    env.wait("the diff statistics", || {
        env.capture(&sidebar).contains("* +2 -1")
    });
    assert_eq!(env.agent_field(&a, "git")["branch"], "main");

    // The worker sees a later change with no event.
    std::fs::write(dir.join("new.txt"), "a\n").unwrap();
    env.wait("the new file", || env.capture(&sidebar).contains("* +3 -1"));
}

#[test]
fn a_configured_key_runs_its_command_in_the_directory_of_the_agent() {
    let env = Env::new();
    let config = env.path("config/kmux/config.yaml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("sidebar:\n  keys:\n    g: 'pwd > \"$KMUX_DIR/../out\"; echo $KMUX_PANE > \"$KMUX_DIR/../pane\"'\n    e: 'exit 3'\n");
    std::fs::write(&config, text).unwrap();
    let dir = env.project("alpha");
    env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar().id;
    env.wait("the tile", || env.capture(&sidebar).contains("alpha"));

    // `g` is the key of the config, not "first".
    env.keys(&sidebar, &["g"]);
    let out = env.path("projects/out");
    env.wait("the output of the command", || {
        std::fs::read_to_string(&out).is_ok_and(|text| text.trim() == dir.to_str().unwrap())
    });
    let pane = env.pane_of(&format!("claude:{}", dir.display())).id;
    assert_eq!(
        std::fs::read_to_string(env.path("projects/pane"))
            .unwrap()
            .trim(),
        pane
    );
    // A command that fails gives a message.
    env.keys(&sidebar, &["e"]);
    env.wait("the message", || env.capture(&sidebar).contains("exit 3"));
}
