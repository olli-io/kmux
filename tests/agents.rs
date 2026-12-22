//! Milestone 1: `new`, `ls`, `pane`.

mod common;
use common::Env;

#[test]
fn new_makes_a_home_session_and_ls_lists_it() {
    let env = Env::new();
    let dir = env.project("app");
    let id = env.ok(&["new", "claude", dir.to_str().unwrap()]);
    assert_eq!(id, format!("claude:{}", dir.display()));

    let pane = env.pane_of(&id);
    assert!(pane.session.starts_with("[CC]"), "{}", pane.session);
    assert!(pane.session.ends_with("/app"), "{}", pane.session);
    let options = env.tmux(&["show-options", "-p", "-t", &pane.id]);
    assert!(options.contains("@kmux_kind claude"), "{options}");
    assert!(
        options.contains(&format!("@kmux_dir {}", dir.display())),
        "{options}"
    );

    let ls = env.ok(&["ls"]);
    assert!(ls.starts_with(&id), "{ls}");
    let json: serde_json::Value = serde_json::from_str(&env.ok(&["ls", "--json"])).unwrap();
    assert_eq!(json[0]["id"], id.as_str());
    assert_eq!(json[0]["project"], "app");
    assert_eq!(json[0]["pane"], pane.id.as_str());

    assert_eq!(env.ok(&["pane", "claude", dir.to_str().unwrap()]), pane.id);
}

#[test]
fn a_second_new_makes_no_second_agent() {
    let env = Env::new();
    let dir = env.project("app");
    std::fs::create_dir_all(dir.join("src/deep")).unwrap();
    let first = env.ok(&["new", "claude", dir.to_str().unwrap()]);
    // A subdirectory resolves to its worktree root: the same agent.
    let second = env.ok(&["new", "claude", dir.join("src/deep").to_str().unwrap()]);
    assert_eq!(first, second);
    assert_eq!(
        env.panes().iter().filter(|p| !p.agent.is_empty()).count(),
        1
    );

    // A different kind in the same directory is a different agent.
    env.ok(&["new", "pi", dir.to_str().unwrap()]);
    assert_eq!(env.ok(&["ls"]).lines().count(), 2);
}

#[test]
fn the_agent_gets_its_environment() {
    let env = Env::with_agent_command("env > \"$PWD/agent-env\"; sleep 100000");
    let dir = env.project("app");
    let id = env.ok(&["new", "opencode", dir.to_str().unwrap()]);
    env.wait("the environment file", || dir.join("agent-env").exists());
    let vars = std::fs::read_to_string(dir.join("agent-env")).unwrap();
    assert!(vars.contains(&format!("KMUX_AGENT={id}")), "{vars}");
    assert!(vars.contains(&format!("KMUX_STATUS_DIR={}", env.path("status").display())));
}

#[test]
fn errors_are_reported() {
    let env = Env::with_agent_command("exit 3");
    let dir = env.project("app");
    let out = env.kmux(&["new", "claude", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("stopped at once"), "{err}");

    assert!(!env.kmux(&["new", "vim"]).status.success());
    assert!(
        !env.kmux(&["pane", "pi", dir.to_str().unwrap()])
            .status
            .success()
    );
    assert!(
        !env.kmux(&["new", "pi", "/nonexistent/dir"])
            .status
            .success()
    );
}
