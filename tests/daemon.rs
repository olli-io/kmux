//! Milestone 2: daemon lifecycle, events, socket protocol.

mod common;
use common::{Env, ids};
use std::time::{Duration, Instant};

#[test]
fn the_daemon_starts_one_time_for_two_concurrent_callers() {
    let env = Env::new();
    let a = env.project("a");
    let b = env.project("b");
    let mut first = env
        .kmux_cmd()
        .args(["new", "claude", a.to_str().unwrap()])
        .spawn()
        .unwrap();
    let mut second = env
        .kmux_cmd()
        .args(["new", "pi", b.to_str().unwrap()])
        .spawn()
        .unwrap();
    assert!(first.wait().unwrap().success());
    assert!(second.wait().unwrap().success());

    assert_eq!(
        env.log().matches("daemon started").count(),
        1,
        "{}",
        env.log()
    );
    assert_eq!(ids(&env.snapshot()).len(), 2);
    let mode = std::fs::metadata(env.daemon_socket().unwrap()).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_subscriber_gets_a_snapshot_after_kill_pane() {
    let env = Env::new();
    let a = env.agent("claude", "a");
    let b = env.agent("pi", "b");
    let (mut wire, first) = env.subscribe();
    assert_eq!(first["v"], 6);
    assert_eq!(ids(&first).len(), 2);

    let pane = env.pane_of(&a).id;
    let start = Instant::now();
    env.tmux(&["kill-pane", "-t", &pane]);
    let next = wire.until(|s| ids(s).len() == 1);
    let elapsed = start.elapsed();
    assert_eq!(ids(&next), [b]);
    assert!(next["rev"].as_u64() > first["rev"].as_u64());
    // The event gives the snapshot, not the timer (5 s).
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
}

#[test]
fn the_hooks_are_gone_after_daemon_stop() {
    let env = Env::new();
    env.agent("claude", "a");
    let hooks = || {
        format!(
            "{}{}",
            env.tmux(&["show-hooks", "-g"]),
            env.tmux(&["show-hooks", "-gw"])
        )
    };
    let installed = hooks();
    for event in [
        "pane-exited",
        "after-kill-pane",
        "session-created",
        "session-closed",
        "client-attached",
        "client-detached",
        "client-session-changed",
        "window-resized",
    ] {
        assert!(
            installed.contains(&format!("{event}[90]")),
            "{event}: {installed}"
        );
    }
    let socket = env.daemon_socket().unwrap();

    assert_eq!(env.ok(&["daemon", "stop"]), "the daemon stopped");
    assert!(!hooks().contains("[90]"), "{}", hooks());
    assert!(!socket.exists());
    assert_eq!(env.ok(&["daemon", "stop"]), "no daemon runs");
    // The agents continue, and `ls` works with no daemon.
    assert_eq!(env.ok(&["ls"]).lines().count(), 1);
}

#[test]
fn notify_never_starts_the_daemon() {
    let env = Env::new();
    let out = env.kmux(&["_notify"]);
    assert!(out.status.success());
    std::thread::sleep(Duration::from_millis(300));
    assert!(env.daemon_socket().is_none());
    assert!(env.log().is_empty());
}

#[test]
fn a_different_version_is_told_to_restart() {
    let env = Env::new();
    env.agent("claude", "a");
    let mut wire = env.connect();
    wire.send(r#"{"v":7,"type":"hide"}"#);
    let reply = wire.recv();
    assert_eq!(reply["type"], "error");
    assert_eq!(reply["restart"], true);

    wire.send(r#"{"v":6,"type":"show","agent":"pi:/nowhere"}"#);
    let reply = wire.recv();
    assert_eq!(reply["type"], "error");
    assert!(reply["message"].as_str().unwrap().contains("no agent"));

    wire.send(r#"{"v":6,"type":"hide"}"#);
    assert_eq!(wire.recv()["type"], "ok");
}

#[test]
fn the_daemon_stops_when_the_tmux_server_is_gone() {
    let env = Env::new();
    env.agent("claude", "a");
    let socket = env.daemon_socket().unwrap();
    // tmux reports nothing when it stops. The safety observation finds it:
    // each 5 s while a subscriber is connected.
    let _subscriber = env.subscribe();
    env.try_tmux(&["kill-server"]);
    env.wait("the daemon socket is removed", || !socket.exists());
}
