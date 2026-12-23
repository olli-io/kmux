//! Milestone 5: hooks setup, status files, the seen rule, the window name.

mod common;
use common::{EXE, Env, report};
use std::time::{SystemTime, UNIX_EPOCH};

fn window_name(env: &Env) -> String {
    env.tmux(&[
        "display-message",
        "-p",
        "-t",
        &env.sidebar().id,
        "#{window_name}",
    ])
    .trim()
    .to_string()
}

#[test]
fn setup_installs_the_claude_hooks() {
    let env = Env::new();
    std::fs::write(env.path("claude/settings.json"), r#"{"model":"opus"}"#).unwrap();

    let check = env.kmux(&["setup", "--check"]);
    assert!(!check.status.success());
    let text = String::from_utf8_lossy(&check.stdout).to_string();
    assert!(text.contains("claude: not installed"), "{text}");
    assert!(text.contains("opencode: not found"), "{text}");
    assert!(text.contains("pi: not found"), "{text}");

    let text = env.ok(&["setup"]);
    assert!(text.contains("claude: installed the hooks"), "{text}");
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(env.path("claude/settings.json")).unwrap())
            .unwrap();
    assert_eq!(settings["model"], "opus");
    let command = |event: &str| settings["hooks"][event][0]["hooks"][0]["command"].clone();
    assert_eq!(command("UserPromptSubmit"), "kmux status working");
    assert_eq!(command("PostToolUse"), "kmux status working");
    assert_eq!(command("Notification"), "kmux status waiting");
    assert_eq!(command("Stop"), "kmux status done");

    assert!(env.ok(&["setup", "--check"]).contains("claude: installed"));

    // opencode and pi, when their directories exist.
    std::fs::create_dir_all(env.path("opencode")).unwrap();
    std::fs::create_dir_all(env.path("pi")).unwrap();
    env.ok(&["setup"]);
    assert!(env.path("opencode/plugins/kmux-status.ts").exists());
    assert!(env.path("pi/extensions/kmux-status.ts").exists());
    let text = env.ok(&["setup", "--check"]);
    assert_eq!(text.matches(": installed").count(), 3, "{text}");
}

#[test]
fn status_without_the_environment_does_nothing() {
    let env = Env::new();
    let out = env
        .kmux_cmd()
        .args(["status", "working"])
        .env_remove("KMUX_AGENT")
        .env_remove("KMUX_STATUS_DIR")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!env.path("status").exists());
    assert!(!env.kmux(&["status", "bogus"]).status.success());
}

#[test]
fn the_tile_shows_each_state_and_the_seen_rule_works() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    let b = env.agent("pi", "beta");
    env.open_ui();
    let sidebar = env.sidebar().id;
    let tile = |name: &str| {
        env.capture(&sidebar)
            .lines()
            .find(|l| l.contains(name))
            .unwrap_or_default()
            .to_string()
    };
    // The icon is on the middle line of the tile, below the name.
    let icon_line = |name: &str| {
        env.capture(&sidebar)
            .lines()
            .skip_while(|l| !l.contains(name))
            .nth(1)
            .unwrap_or_default()
            .to_string()
    };
    env.wait("the tiles", || tile("alpha").starts_with("█      alpha"));

    // working: a spinner.
    report(&env, &a, "working");
    env.wait("status working", || {
        env.agent_field(&a, "status") == "working"
    });
    // Frame 0 of the `working` icon.
    env.wait("the working icon", || tile("alpha").starts_with("█  ▗▖"));
    env.wait("the elapsed time", || tile("alpha").contains(" 0:"));

    // waiting, not on view: `?`, first in the list, and in the window name.
    report(&env, &b, "waiting");
    env.wait("the waiting icon", || {
        icon_line("beta").starts_with("█  ▘▞")
    });
    assert_eq!(env.agent_field(&b, "seen"), false);
    env.wait("the window name", || window_name(&env) == "kmux [1!]");
    assert!(
        env.capture(&sidebar)
            .lines()
            .find(|l| l.starts_with('█'))
            .unwrap()
            .contains("beta")
    );

    // The agent comes into the slot and the UI session has a client: seen.
    env.ok(&["show", &b]);
    env.wait("seen", || env.agent_field(&b, "seen") == true);
    env.wait("the window name", || window_name(&env) == "kmux");
    assert!(icon_line("beta").starts_with("█  ▘▞"));

    // done while on view: seen at once. The mark of `waiting` must not be
    // later than the new status: wait until its second comes.
    let seen = env.tmux(&[
        "display-message",
        "-p",
        "-t",
        &env.pane_of(&b).id,
        "#{@kmux_seen}",
    ]);
    let seen: u64 = seen.trim().parse().unwrap();
    env.wait("the second of the mark", || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            >= seen
    });
    report(&env, &b, "done");
    env.wait("the done icon", || icon_line("beta").starts_with("█  ▖▌"));
    env.wait("seen", || env.agent_field(&b, "seen") == true);

    // done while not on view: not seen until it is shown.
    report(&env, &a, "done");
    env.wait("status done", || env.agent_field(&a, "status") == "done");
    assert_eq!(env.agent_field(&a, "seen"), false);
    env.ok(&["show", &a]);
    env.wait("seen", || env.agent_field(&a, "seen") == true);

    // clear: no status.
    report(&env, &a, "clear");
    env.wait("no status", || env.agent_field(&a, "status").is_null());
}

#[test]
fn seen_needs_a_client_on_the_ui_session() {
    let env = Env::new();
    let a = env.agent("claude", "alpha");
    env.open_ui();
    let sidebar = env.sidebar();
    env.tmux(&["detach-client", "-s", &sidebar.session_id]);
    env.wait("no client", || env.clients(&sidebar.session_id) == 0);

    report(&env, &a, "waiting");
    env.ok(&["show", &a]);
    env.wait("status waiting", || {
        env.agent_field(&a, "status") == "waiting"
    });
    assert_eq!(env.agent_field(&a, "seen"), false, "nobody sees the UI");
    assert_eq!(window_name(&env), "kmux [1!]");
}

/// The agent process reports its status with only its environment and the
/// status directory: no socket, no tmux. This is the path that a sandbox
/// permits. (A real sandbox is not part of this test.)
#[test]
fn a_status_file_from_the_agent_process_arrives() {
    let env = Env::with_agent_command(&format!(
        "env -u KMUX_TMUX_SOCKET -u TMUX -u XDG_RUNTIME_DIR '{EXE}' status waiting; sleep 100000"
    ));
    let a = env.agent("claude", "alpha");
    env.wait("status waiting", || {
        env.agent_field(&a, "status") == "waiting"
    });
    assert!(env.agent_field(&a, "status_ts").as_u64().unwrap() > 1_700_000_000);

    // The daemon deletes the file of an agent that is gone (after the grace time).
    // The directory also has `panes/` (the agent id of each pane).
    let files = || {
        std::fs::read_dir(env.path("status"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count()
    };
    assert_eq!(files(), 1);
    // A file that does not parse is rejected and changes nothing.
    std::fs::write(env.path("status/bad.json"), "{").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(env.agent_field(&a, "status"), "waiting");
}
