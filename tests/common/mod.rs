//! Test harness: a private tmux server (`tmux -L kmux-test-<pid>-<n>`).
//!
//! Safety: each process gets `TMUX_TMPDIR` in a temporary directory and an
//! explicit `KMUX_TMUX_SOCKET`, and `TMUX` is removed. A process can thus
//! never reach the tmux server of the user, also not through a default. The
//! kitty variables are removed: a test must not change the focus of the user.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

pub const EXE: &str = env!("CARGO_BIN_EXE_kmux");
const PANE_DEBUG: &str = "#{session_name} #{window_id} #{pane_id} w=#{pane_width} role=#{@kmux_role} ui=#{@kmux_ui} #{@kmux_agent} seen=#{@kmux_seen}";
static COUNTER: AtomicUsize = AtomicUsize::new(0);
/// The directory and the tmux socket of each live `Env`.
static LIVE: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());
static ON_SIGNAL: Once = Once::new();

/// On Ctrl+C no `Drop` runs: stop the servers and the daemons here.
fn clean_up_on_signal() {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM]).unwrap();
    std::thread::spawn(move || {
        if let Some(signal) = signals.forever().next() {
            // The lock stays until the exit: no test can start a new server.
            let live = LIVE.lock().unwrap();
            for (dir, socket) in live.iter() {
                stop(dir, socket);
                let _ = std::fs::remove_dir_all(dir);
            }
            std::process::exit(128 + signal);
        }
    });
}

/// Stop the daemon and the tmux server of an `Env`.
fn stop(dir: &Path, socket: &Path) {
    let mut daemon = Command::new(EXE);
    daemon.args(["daemon", "stop"]);
    let mut server = Command::new("tmux");
    server.arg("-S").arg(socket).arg("kill-server");
    for mut cmd in [daemon, server] {
        apply(&mut cmd, dir, socket);
        let _ = cmd.stdin(Stdio::null()).output();
    }
}

/// The environment of each process of a test.
fn apply(cmd: &mut Command, dir: &Path, socket: &Path) {
    cmd.env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("KITTY_LISTEN_ON")
        .env_remove("KITTY_WINDOW_ID")
        .env("TMUX_TMPDIR", dir)
        .env("KMUX_TMUX_SOCKET", socket)
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("CLAUDE_CONFIG_DIR", dir.join("claude"))
        .env("OPENCODE_CONFIG_DIR", dir.join("opencode"))
        .env("PI_CODING_AGENT_DIR", dir.join("pi"))
        .env("KMUX_LOG", "debug");
}

pub struct Env {
    dir: tempfile::TempDir,
    pub socket: PathBuf,
    label: String,
}

#[derive(Debug, Clone)]
pub struct PaneRow {
    pub session: String,
    pub session_id: String,
    pub window: String,
    pub id: String,
    pub role: String,
    pub agent: String,
    pub ui: bool,
    pub width: u16,
    pub active: bool,
}

impl Env {
    pub fn new() -> Self {
        Self::with_agent_command("sleep 100000")
    }

    /// A server whose agents run `command`.
    pub fn with_agent_command(command: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let label = format!(
            "kmux-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let socket = dir
            .path()
            .join(format!("tmux-{}", nix::unistd::getuid()))
            .join(&label);
        ON_SIGNAL.call_once(clean_up_on_signal);
        LIVE.lock()
            .unwrap()
            .push((dir.path().to_path_buf(), socket.clone()));
        let env = Env { dir, socket, label };
        for sub in ["run", "state", "config/kmux", "projects", "claude"] {
            std::fs::create_dir_all(env.path(sub)).unwrap();
        }
        let agent = format!("{{command: {command:?}}}");
        std::fs::write(
            env.path("config/kmux/config.yaml"),
            format!(
                "status_dir: {}\nproject_roots: [{}]\nagents:\n  claude: {agent}\n  opencode: {agent}\n  pi: {agent}\n",
                env.path("status").display(),
                env.path("projects").display(),
            ),
        )
        .unwrap();

        let mut start = Command::new("tmux");
        start.args(["-L", &env.label, "-f", "/dev/null"]);
        start.args(["new-session", "-d", "-s", "base", "-x", "200", "-y", "50"]);
        start.arg("sleep 100000");
        env.apply(&mut start);
        let out = start.output().unwrap();
        assert!(out.status.success(), "tmux: {out:?}");
        assert_eq!(
            env.tmux(&["display-message", "-p", "#{socket_path}"])
                .trim(),
            env.socket.display().to_string(),
            "the private server must be at the expected socket"
        );
        env
    }

    pub fn path(&self, sub: &str) -> PathBuf {
        self.dir.path().join(sub)
    }

    fn apply(&self, cmd: &mut Command) {
        apply(cmd, self.dir.path(), &self.socket);
    }

    pub fn tmux(&self, args: &[&str]) -> String {
        let out = self.try_tmux(args);
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    pub fn try_tmux(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new("tmux");
        cmd.arg("-S").arg(&self.socket).args(args);
        self.apply(&mut cmd);
        cmd.output().unwrap()
    }

    pub fn kmux_cmd(&self) -> Command {
        let mut cmd = Command::new(EXE);
        self.apply(&mut cmd);
        cmd.stdin(Stdio::null());
        cmd
    }

    pub fn kmux(&self, args: &[&str]) -> Output {
        self.kmux_cmd().args(args).output().unwrap()
    }

    /// Run kmux, assert success, return the standard output.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.kmux(args);
        assert!(out.status.success(), "kmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Make a project directory with a `.git` directory.
    pub fn project(&self, name: &str) -> PathBuf {
        let dir = self.path("projects").join(name);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    /// Start an agent and return its id.
    pub fn agent(&self, kind: &str, project: &str) -> String {
        let dir = self.project(project);
        self.ok(&["new", kind, dir.to_str().unwrap()])
    }

    pub fn panes(&self) -> Vec<PaneRow> {
        let format = [
            "#{session_name}",
            "#{session_id}",
            "#{window_id}",
            "#{pane_id}",
            "#{@kmux_role}",
            "#{@kmux_agent}",
            "#{@kmux_ui}",
            "#{pane_width}",
            "#{pane_active}",
        ]
        .join("\t");
        self.tmux(&["list-panes", "-a", "-F", &format])
            .lines()
            .map(|line| {
                let f: Vec<&str> = line.split('\t').collect();
                PaneRow {
                    session: f[0].to_string(),
                    session_id: f[1].to_string(),
                    window: f[2].to_string(),
                    id: f[3].to_string(),
                    role: f[4].to_string(),
                    agent: f[5].to_string(),
                    ui: f[6] == "1",
                    width: f[7].parse().unwrap(),
                    active: f[8] == "1",
                }
            })
            .collect()
    }

    /// The panes of the UI window.
    pub fn ui_panes(&self) -> Vec<PaneRow> {
        self.panes().into_iter().filter(|p| p.ui).collect()
    }

    pub fn sidebar(&self) -> PaneRow {
        self.ui_panes()
            .into_iter()
            .find(|p| p.role == "sidebar")
            .expect("a sidebar pane")
    }

    /// The pane of the UI window that is not the sidebar.
    pub fn slot(&self) -> Option<PaneRow> {
        let mut others: Vec<PaneRow> = self
            .ui_panes()
            .into_iter()
            .filter(|p| p.role != "sidebar")
            .collect();
        (others.len() == 1).then(|| others.remove(0))
    }

    /// The id of the agent on view, or an empty string. The pane of the
    /// agent on view is in the slot.
    pub fn on_view(&self) -> String {
        self.slot().map(|p| p.agent).unwrap_or_default()
    }

    pub fn pane_of(&self, agent: &str) -> PaneRow {
        self.panes()
            .into_iter()
            .find(|p| p.agent == agent)
            .unwrap_or_else(|| panic!("no pane for {agent}"))
    }

    pub fn clients(&self, session_id: &str) -> usize {
        self.tmux(&["list-clients", "-F", "#{session_id}"])
            .lines()
            .filter(|l| *l == session_id)
            .count()
    }

    /// Each agent pane that is not on view is alone in a window of its own
    /// session.
    pub fn assert_agents_at_home(&self) {
        let panes = self.panes();
        for pane in panes.iter().filter(|p| !p.agent.is_empty() && !p.ui) {
            let count = panes.iter().filter(|p| p.window == pane.window).count();
            assert_eq!(count, 1, "{panes:#?}");
        }
    }

    /// Run kmux in a new window of the base session, as from a different
    /// terminal: `TMUX` is not set, the socket comes from the environment of
    /// the private server. Returns the pane id of that terminal.
    pub fn terminal(&self, args: &str) -> String {
        self.tmux(&[
            "new-window",
            "-d",
            "-t",
            "base:",
            "-P",
            "-F",
            "#{pane_id}",
            &format!("env -u TMUX -u TMUX_PANE '{EXE}' {args}; sleep 100000"),
        ])
        .trim()
        .to_string()
    }

    /// The sidebar has the default 20% of the UI window, 30 to 60 columns. The border between
    /// the two panes is one column.
    pub fn sidebar_width_ok(&self) -> bool {
        let window = self.ui_panes().iter().map(|p| p.width).sum::<u16>() + 1;
        self.sidebar().width == (window * 20 / 100).clamp(30, 60)
    }

    /// Open the UI from a terminal, as the user does. With agents, the first
    /// agent of the list is in the slot. Returns the pane id of the terminal.
    pub fn open_ui_as_user(&self) -> String {
        let terminal = self.terminal("");
        let agents = self.panes().iter().any(|p| !p.agent.is_empty());
        self.wait("the UI window with a slot and a client", || {
            self.slot().is_some_and(|p| {
                if agents {
                    !p.agent.is_empty()
                } else {
                    p.role == "slot"
                }
            }) && self.clients(&self.sidebar().session_id) == 1
        });
        self.wait("the sidebar width", || self.sidebar_width_ok());
        terminal
    }

    /// Open the UI, then show no agent in the slot.
    pub fn open_ui(&self) -> String {
        let terminal = self.open_ui_as_user();
        self.hide();
        self.wait("the empty slot", || {
            self.slot().is_some_and(|p| p.role == "slot")
        });
        terminal
    }

    pub fn hide(&self) {
        let mut wire = self.connect();
        wire.send(r#"{"v":6,"type":"hide"}"#);
        assert_eq!(wire.recv()["type"], "ok");
    }

    pub fn capture(&self, pane: &str) -> String {
        self.tmux(&["capture-pane", "-p", "-t", pane])
    }

    pub fn keys(&self, pane: &str, keys: &[&str]) {
        let mut args = vec!["send-keys", "-t", pane];
        args.extend(keys);
        self.tmux(&args);
    }

    /// Poll until the condition is true. Panics after 10 s.
    pub fn wait(&self, what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            if Instant::now() > deadline {
                let panes = String::from_utf8_lossy(
                    &self
                        .try_tmux(&["list-panes", "-a", "-F", PANE_DEBUG])
                        .stdout,
                )
                .into_owned();
                panic!(
                    "timeout: {what}\npanes:\n{panes}\nlog:\n{}",
                    self.log_tail()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.path("state/kmux/daemon.log")).unwrap_or_default()
    }

    fn log_tail(&self) -> String {
        let log = self.log();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(30)..]
            .iter()
            .map(|l| l.chars().take(300).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The tmux invocations of the daemon (log lines), without snapshots.
    pub fn tmux_writes(&self) -> Vec<String> {
        self.log()
            .lines()
            .filter(|l| l.contains(" tmux: "))
            .filter(|l| !l.contains("argv=[\"list-panes\""))
            .map(str::to_string)
            .collect()
    }

    /// All tmux invocations of the daemon (log lines).
    pub fn tmux_calls(&self) -> usize {
        self.log().lines().filter(|l| l.contains(" tmux: ")).count()
    }

    pub fn daemon_socket(&self) -> Option<PathBuf> {
        std::fs::read_dir(self.path("run/kmux"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "sock"))
    }

    /// The status directory of this tmux server. Its name is the instance
    /// name in the socket path of the daemon, thus the daemon must run.
    pub fn status_dir(&self) -> PathBuf {
        let socket = self.daemon_socket().expect("a daemon socket");
        self.path("status").join(socket.file_stem().unwrap())
    }

    /// A raw connection to the daemon. The test does the framing itself.
    pub fn connect(&self) -> Wire {
        let path = self.daemon_socket().expect("a daemon socket");
        let stream = UnixStream::connect(path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Wire { stream }
    }

    /// Subscribe and return the connection and the first snapshot.
    pub fn subscribe(&self) -> (Wire, serde_json::Value) {
        let mut wire = self.connect();
        wire.send(r#"{"v":6,"type":"subscribe"}"#);
        let first = wire.recv();
        assert_eq!(first["type"], "snapshot");
        (wire, first)
    }

    pub fn snapshot(&self) -> serde_json::Value {
        self.subscribe().1
    }

    pub fn agent_field(&self, id: &str, field: &str) -> serde_json::Value {
        self.snapshot()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .map(|a| a[field].clone())
            .unwrap_or(serde_json::Value::Null)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        stop(self.dir.path(), &self.socket);
        LIVE.lock()
            .unwrap()
            .retain(|(dir, _)| dir != self.dir.path());
    }
}

pub struct Wire {
    stream: UnixStream,
}

impl Wire {
    pub fn send(&mut self, json: &str) {
        let mut buf = (json.len() as u32).to_be_bytes().to_vec();
        buf.extend_from_slice(json.as_bytes());
        self.stream.write_all(&buf).unwrap();
    }

    pub fn recv(&mut self) -> serde_json::Value {
        let mut len = [0u8; 4];
        self.stream.read_exact(&mut len).unwrap();
        let mut payload = vec![0u8; u32::from_be_bytes(len) as usize];
        self.stream.read_exact(&mut payload).unwrap();
        serde_json::from_slice(&payload).unwrap()
    }

    /// Read snapshots until one satisfies the condition.
    pub fn until(&mut self, condition: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            let msg = self.recv();
            if msg["type"] == "snapshot" && condition(&msg) {
                return msg;
            }
        }
    }
}

pub fn ids(snapshot: &serde_json::Value) -> Vec<String> {
    snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect()
}

/// Report a status as the hook of an agent does.
pub fn report(env: &Env, agent: &str, state: &str) {
    let out = env
        .kmux_cmd()
        .args(["status", state])
        .env("KMUX_AGENT", agent)
        .env("KMUX_STATUS_DIR", env.status_dir())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
