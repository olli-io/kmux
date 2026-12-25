//! The daemon: one thread that owns all tmux writes.
//!
//! ```text
//! wait for: event | request | status file change | timer
//!   -> snapshot -> merge status files -> plan -> apply -> publish if changed
//! ```
//!
//! The state comes from tmux options and status files, and the maps here are
//! caches of them. Only the clients and the picker are private state: a new
//! daemon starts without them.

pub mod hooks;
pub mod server;

use crate::config::Config;
use crate::domain::{AgentId, now_secs, sort_agents};
use crate::features::{agents, git, kitty, slot, status};
use crate::proto::{self, KittyWindow, Request, Response, SnapshotMsg, frame::write_frame};
use crate::tmux::{
    RealTmux, Snapshot, TmuxCmd, TmuxError, run as tmux_run, self_command, snapshot::snapshot,
};
use anyhow::{Context, Result};
use server::Msg;
use slot::Show;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Events within this time become one pass.
const DEBOUNCE: Duration = Duration::from_millis(50);
/// The safety observation while a sidebar is connected, and if not.
const TIMER_WATCHED: Duration = Duration::from_secs(5);
const TIMER_ALONE: Duration = Duration::from_secs(30);
/// Stop when no agent and no UI session exist for this time.
const IDLE_STOP: Duration = Duration::from_secs(30);

struct Client {
    stream: UnixStream,
    subscribed: bool,
    /// This connection is `kmux slot`.
    slot: Option<SlotTerm>,
}

/// The terminal of `kmux slot`.
struct SlotTerm {
    tty: String,
    kitty: Option<KittyWindow>,
}

/// The picker is in the slot.
struct Picker {
    /// The agent that was on view: `Esc` puts it back.
    back: Option<AgentId>,
    /// The sidebar pane, if it was the active pane: `Esc` selects it again.
    sidebar: Option<String>,
}

struct Daemon {
    tmux: RealTmux,
    config: Config,
    clients: HashMap<u64, Client>,
    inbox: status::Inbox,
    locations: agents::view::Locations,
    hostname: String,
    published: SnapshotMsg,
    idle_since: Option<Instant>,
    sidebar_cmd: String,
    placeholder_cmd: String,
    /// The command of the tmux hooks, and the tmux server that has them.
    notify_cmd: String,
    hooked_pid: String,
    /// The content of `<status dir>/panes`.
    pane_map: Option<agents::adopt::PaneMap>,
    /// The last result of the git worker.
    git: git::Statuses,
    git_tx: Sender<Vec<PathBuf>>,
    /// The directories that the git worker has.
    git_dirs: Vec<PathBuf>,
    picker: Option<Picker>,
    /// A pass was done. The main loop resets it before a request.
    passed: bool,
}

enum Flow {
    Continue,
    Stop,
}

/// Send a message to a client. Returns false if the client is gone (usual for
/// `_notify`) or does not read.
fn send(mut stream: &UnixStream, response: &Response) -> bool {
    let sent = proto::encode(response)
        .ok()
        .and_then(|payload| write_frame(&mut stream, &payload).ok())
        .is_some();
    if !sent {
        // The reader thread then sends `Msg::Closed`, which removes the entry
        // and puts the slot pane back after `kmux slot`.
        let _ = stream.shutdown(Shutdown::Both);
    }
    sent
}

impl Daemon {
    fn want(&self, show: Show) -> slot::Want {
        slot::Want {
            show,
            sidebar_width: self.config.sidebar.width(),
            sidebar_cmd: self.sidebar_cmd.clone(),
            placeholder_cmd: self.placeholder_cmd.clone(),
            slot_tty: self.slot_term().map(|(_, term)| term.tty.clone()),
        }
    }

    fn slot_term(&self) -> Option<(&UnixStream, &SlotTerm)> {
        self.clients
            .values()
            .find_map(|c| c.slot.as_ref().map(|term| (&c.stream, term)))
    }

    /// One pass. Publishes a snapshot if it changed.
    fn pass(&mut self, show: Show) -> Result<Snapshot, TmuxError> {
        let want = self.want(show);
        let inbox = &self.inbox;
        let slot_stream = self.slot_term().map(|(stream, _)| stream);
        let attach = |pane: &str| {
            let response = Response::Attach {
                session: pane.to_string(),
            };
            slot_stream.is_some_and(|stream| send(stream, &response))
        };
        // The adoption goes into the invocation of the pass: an idle daemon
        // must start no more than its one observation.
        let snap = slot::pass(
            &self.tmux,
            &want,
            &|s| {
                let mut cmds = agents::adopt::cmds(s);
                if !cmds.is_empty() {
                    tracing::info!(commands = cmds.len(), "adopt agents");
                }
                cmds.extend(status::marks(s, inbox, now_secs()));
                cmds
            },
            &attach,
        )?;

        // A new tmux server can come on the same socket before this daemon
        // sees that the old one is gone.
        if snap.server_pid != self.hooked_pid {
            match install_hooks(&self.tmux, &self.notify_cmd) {
                Ok(pid) => self.hooked_pid = pid,
                Err(TmuxError::ServerGone) => return Err(TmuxError::ServerGone),
                Err(e) => tracing::warn!("cannot install the tmux hooks: {e}"),
            }
        }

        let pane_map = agents::adopt::pane_map(&snap);
        if self.pane_map.as_ref() != Some(&pane_map) {
            let status_dir = self.config.status_dir(self.tmux.socket());
            if let Err(e) = agents::adopt::write_pane_map(&status_dir, &pane_map) {
                tracing::warn!("cannot write the pane files: {e}");
            }
            self.pane_map = Some(pane_map);
        }

        let mut agents = agents::view::build(&snap, &mut self.locations, &self.hostname);
        let live: HashSet<AgentId> = agents.iter().map(|a| a.id.clone()).collect();
        self.inbox.prune(&live);
        status::merge(&mut agents, &snap, &self.inbox);
        for agent in &mut agents {
            agent.git = self.git.get(&agent.dir).cloned();
        }
        sort_agents(&mut agents);

        self.idle_since = if agents.is_empty() && snap.ui().is_none() {
            self.idle_since.or_else(|| Some(Instant::now()))
        } else {
            None
        };

        let next = SnapshotMsg {
            rev: self.published.rev,
            on_view: snap.on_view().and_then(|p| p.agent.clone()),
            warnings: slot::warnings(&snap),
            agents,
            picker: self.picker.is_some(),
            slot_terminal: self.slot_term().is_some(),
        };
        if next != self.published {
            self.published = SnapshotMsg {
                rev: next.rev + 1,
                ..next
            };
            self.publish();
        }
        self.watch_git(false);
        self.passed = true;
        Ok(snap)
    }

    /// Give the agent directories to the git worker. With no sidebar there
    /// is nothing to watch. `now`: collect now, also if the list is the same.
    fn watch_git(&mut self, now: bool) {
        let mut dirs: Vec<PathBuf> = if self.clients.values().any(|c| c.subscribed) {
            self.published
                .agents
                .iter()
                .map(|a| a.dir.clone())
                .collect()
        } else {
            Vec::new()
        };
        dirs.sort();
        dirs.dedup();
        if now || dirs != self.git_dirs {
            self.git_dirs.clone_from(&dirs);
            let _ = self.git_tx.send(dirs);
        }
    }

    /// A result of the git worker. No tmux call is necessary.
    fn set_git(&mut self, statuses: git::Statuses) {
        self.git = statuses;
        let mut changed = false;
        for agent in &mut self.published.agents {
            let status = self.git.get(&agent.dir);
            if agent.git.as_ref() != status {
                agent.git = status.cloned();
                changed = true;
            }
        }
        if changed {
            self.published.rev += 1;
            self.publish();
        }
    }

    fn write(&mut self, id: u64, response: &Response) {
        let Some(client) = self.clients.get_mut(&id) else {
            return;
        };
        if !send(&client.stream, response) {
            client.subscribed = false;
        }
    }

    fn publish(&mut self) {
        let response = Response::Snapshot(self.published.clone());
        let ids: Vec<u64> = self
            .clients
            .iter()
            .filter(|(_, c)| c.subscribed)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.write(id, &response);
        }
    }

    fn reply(&mut self, id: u64, result: Result<()>) {
        let response = match result {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error {
                message: format!("{e:#}"),
                restart: false,
            },
        };
        self.write(id, &response);
    }

    /// The agent after or before the agent on view, in the published order.
    fn neighbour(&self, next: bool) -> Option<AgentId> {
        let agents = &self.published.agents;
        let len = agents.len();
        if len == 0 {
            return None;
        }
        let current = self
            .published
            .on_view
            .as_ref()
            .and_then(|id| agents.iter().position(|a| &a.id == id));
        let index = match (current, next) {
            (Some(i), true) => (i + 1) % len,
            (Some(i), false) => (i + len - 1) % len,
            (None, true) => 0,
            (None, false) => len - 1,
        };
        Some(agents[index].id.clone())
    }

    fn show(&mut self, id: AgentId, focus: bool) -> Result<()> {
        // An agent in the slot is the end of the picker.
        self.picker = None;
        let snap = self.pass(Show::Agent {
            id: id.clone(),
            focus,
        })?;
        snap.agent(&id).with_context(|| format!("no agent {id}"))?;
        // With no UI window, or with a window that the user changed, there
        // is no slot.
        let pane = snap
            .ui()
            .and_then(|ui| ui.slot())
            .filter(|p| p.is_slot() || p.is_agent());
        let term = self.slot_term().map(|(_, term)| term);
        anyhow::ensure!(
            (pane.is_none() && term.is_none())
                || snap.on_view().and_then(|p| p.agent.as_ref()) == Some(&id),
            "the slot cannot show the agent {id}"
        );
        // The focus of a terminal is not in tmux.
        if focus && let Some(window) = term.and_then(|term| term.kitty.as_ref()) {
            kitty::focus(window);
        }
        Ok(())
    }

    fn kill(&mut self, id: &AgentId) -> Result<()> {
        let cmds = agents::kill_cmds(&snapshot(&self.tmux)?, id);
        anyhow::ensure!(!cmds.is_empty(), "no agent {id}");
        tmux_run(&self.tmux, &cmds)?;
        self.observe()?;
        Ok(())
    }

    /// Start the agent again in its pane. The new process has no status.
    fn restart(&mut self, id: &AgentId) -> Result<()> {
        let status_dir = self.config.status_dir(self.tmux.socket());
        let cmds = agents::restart_cmds(&snapshot(&self.tmux)?, id, &status_dir);
        anyhow::ensure!(!cmds.is_empty(), "no agent {id}");
        tmux_run(&self.tmux, &cmds)?;
        status::write_status(&status_dir, id, "clear", now_secs())?;
        self.inbox.rescan();
        self.observe()?;
        Ok(())
    }

    /// Show the picker in the slot: the slot pane in the UI window, or the
    /// terminal of `kmux slot`. `close`: put back the agent that was on view.
    fn picker(&mut self, close: bool) -> Result<()> {
        if close {
            let Some(was) = self.picker.take() else {
                return Ok(());
            };
            let agents = &self.published.agents;
            match was.back.filter(|id| agents.iter().any(|a| &a.id == id)) {
                Some(id) => self.show(id, false)?,
                None => drop(self.pass(Show::Keep)?),
            }
            if let Some(pane) = was.sidebar {
                tmux_run(&self.tmux, &[TmuxCmd::select_pane(&pane)])?;
            }
            return Ok(());
        }
        // A second request keeps the agent of the first.
        if self.picker.is_none() {
            let sidebar = snapshot(&self.tmux)?
                .ui()
                .and_then(|ui| ui.sidebar)
                .filter(|pane| pane.active)
                .map(|pane| pane.id.clone());
            self.picker = Some(Picker {
                back: self.published.on_view.clone(),
                sidebar,
            });
        }
        let snap = self.pass(Show::Nothing { only: None })?;
        // The keys must go to the picker.
        let pane = snap.ui().and_then(|ui| ui.slot()).filter(|p| p.is_slot());
        match (self.slot_term(), pane) {
            (Some((_, term)), _) => {
                if let Some(window) = &term.kitty {
                    kitty::focus(window);
                }
            }
            (None, Some(pane)) => {
                tmux_run(&self.tmux, &[TmuxCmd::select_pane(&pane.id)])?;
            }
            (None, None) => {
                self.picker = None;
                self.pass(Show::Keep)?;
                anyhow::bail!("no slot for the picker");
            }
        }
        Ok(())
    }

    /// `kmux slot` connected. Its terminal shows the agent that was on view,
    /// or the first agent of the list.
    fn register_slot(&mut self, id: u64, term: SlotTerm) -> Result<()> {
        for client in self.clients.values_mut() {
            client.slot = None;
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.slot = Some(term);
            client.subscribed = true;
        }
        self.watch_git(false);
        let agent = self
            .published
            .on_view
            .clone()
            .or_else(|| self.published.agents.first().map(|a| a.id.clone()));
        let result = match agent {
            Some(id) => self.show(id, false),
            None => self.pass(Show::Keep).map(|_| ()).map_err(Into::into),
        };
        let response = Response::Snapshot(self.published.clone());
        self.write(id, &response);
        result
    }

    fn request(&mut self, id: u64, request: Request) -> Result<Flow, TmuxError> {
        let result = match request {
            Request::Slot { tty, kitty } => {
                if let Err(e) = self.register_slot(id, SlotTerm { tty, kitty }) {
                    if matches!(e.downcast_ref::<TmuxError>(), Some(TmuxError::ServerGone)) {
                        return Err(TmuxError::ServerGone);
                    }
                    tracing::warn!("slot terminal: {e:#}");
                }
                return Ok(Flow::Continue);
            }
            Request::Subscribe => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.subscribed = true;
                }
                self.watch_git(false);
                let response = Response::Snapshot(self.published.clone());
                self.write(id, &response);
                return Ok(Flow::Continue);
            }
            Request::Notify => unreachable!("the main loop handles `notify`"),
            Request::Shutdown => {
                self.reply(id, Ok(()));
                return Ok(Flow::Stop);
            }
            Request::Show {
                agent,
                next,
                prev,
                focus,
            } => match agent.or_else(|| {
                if next || prev {
                    self.neighbour(next)
                } else {
                    None
                }
            }) {
                Some(agent) => self.show(agent, focus),
                None => Err(anyhow::anyhow!("no agent to show")),
            },
            Request::Hide { agent } => self
                .pass(Show::Nothing { only: agent })
                .map(|_| ())
                .map_err(Into::into),
            Request::Kill { agent } => self.kill(&agent),
            Request::Restart { agent } => self.restart(&agent),
            Request::Picker { close } => self.picker(close),
        };
        if let Err(e) = &result
            && matches!(e.downcast_ref::<TmuxError>(), Some(TmuxError::ServerGone))
        {
            return Err(TmuxError::ServerGone);
        }
        self.reply(id, result);
        Ok(Flow::Continue)
    }

    /// A pass with no request. Only a lost tmux server is an error.
    fn observe(&mut self) -> Result<(), TmuxError> {
        let before = self.published.on_view.clone();
        let result = self.pass(Show::Keep).and_then(|snap| {
            // The agent on view stopped: show the first agent of the list.
            // The placeholder stays only when no agent exists.
            let stopped = before.is_some_and(|id| snap.agent(&id).is_none());
            match self.published.agents.first().map(|a| a.id.clone()) {
                Some(id) if stopped && snap.on_view().is_none() => {
                    self.pass(Show::Agent { id, focus: false })
                }
                _ => Ok(snap),
            }
        });
        match result {
            Ok(_) => Ok(()),
            Err(TmuxError::ServerGone) => Err(TmuxError::ServerGone),
            Err(e) => {
                tracing::warn!("pass failed: {e}");
                Ok(())
            }
        }
    }

    fn timer(&self) -> Duration {
        if self.clients.values().any(|c| c.subscribed) {
            TIMER_WATCHED
        } else {
            TIMER_ALONE
        }
    }

    fn main_loop(&mut self, rx: &Receiver<Msg>) -> Result<(), TmuxError> {
        self.inbox.rescan();
        self.observe()?;
        let mut pending: Option<Instant> = None;
        let mut rescan = false;
        let mut next_timer = Instant::now() + self.timer();
        loop {
            let now = Instant::now();
            let deadline = pending.map_or(next_timer, |first| first + DEBOUNCE);
            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(Msg::Connected(id, stream)) => {
                    self.clients.insert(
                        id,
                        Client {
                            stream,
                            subscribed: false,
                            slot: None,
                        },
                    );
                }
                Ok(Msg::Closed(id)) => {
                    // Without `kmux slot`, the UI window gets its slot pane
                    // again, with the agent that was on view.
                    if self.clients.remove(&id).is_some_and(|c| c.slot.is_some()) {
                        pending.get_or_insert(now);
                        if let Some(agent) = self.published.on_view.clone()
                            && let Err(e) = self.show(agent, false)
                        {
                            if matches!(e.downcast_ref::<TmuxError>(), Some(TmuxError::ServerGone))
                            {
                                return Err(TmuxError::ServerGone);
                            }
                            tracing::warn!("slot pane: {e:#}");
                        }
                    }
                    self.watch_git(false);
                }
                Ok(Msg::Git(statuses)) => self.set_git(statuses),
                Ok(Msg::WrongVersion(id)) => {
                    self.write(
                        id,
                        &Response::Error {
                            message: "the daemon has a different version: restart it".to_string(),
                            restart: true,
                        },
                    );
                }
                Ok(Msg::Status) => {
                    rescan = true;
                    pending.get_or_insert(now);
                }
                Ok(Msg::Request(id, Request::Notify)) => {
                    pending.get_or_insert(now);
                    self.write(id, &Response::Ok);
                }
                Ok(Msg::Request(id, request)) => {
                    if std::mem::take(&mut rescan) {
                        self.inbox.rescan();
                        self.watch_git(true);
                    }
                    self.passed = false;
                    if let Flow::Stop = self.request(id, request)? {
                        return Ok(());
                    }
                    if self.passed {
                        // The pass of the request included the pending events.
                        pending = None;
                        next_timer = Instant::now() + self.timer();
                    } else {
                        // The pending events stay. A new subscriber makes the
                        // timer faster.
                        next_timer = next_timer.min(Instant::now() + self.timer());
                    }
                }
                Ok(Msg::Shutdown) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {
                    let changed = std::mem::take(&mut rescan);
                    if pending.take().is_none() || changed {
                        // The timer also reads the status files again.
                        self.inbox.rescan();
                    }
                    if changed {
                        // An agent that changes its status changed files, usually.
                        self.watch_git(true);
                    }
                    self.observe()?;
                    if self.idle_since.is_some_and(|t| t.elapsed() >= IDLE_STOP) {
                        tracing::info!("no agent and no UI session: stop");
                        return Ok(());
                    }
                    next_timer = Instant::now() + self.timer();
                }
            }
        }
    }
}

/// Install the tmux hooks. Returns the process id of the tmux server.
fn install_hooks(tmux: &RealTmux, notify: &str) -> Result<String, TmuxError> {
    let mut cmds = hooks::install_cmds(notify);
    cmds.push(TmuxCmd::new(["display-message", "-p", "#{pid}"]));
    Ok(tmux_run(tmux, &cmds)?.trim().to_string())
}

/// `kmux _daemon`. Returns at once if a different daemon has the lock. With
/// no tmux server, the error is `TmuxError::ServerGone`.
pub fn run(tmux: RealTmux) -> Result<()> {
    // No terminal: a session of its own.
    let _ = nix::unistd::setsid();

    let dir = proto::runtime_dir();
    status::make_private_dir(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let lock_path = proto::lock_path(tmux.socket());
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("cannot open {}", lock_path.display()))?;
    let Ok(mut lock) =
        nix::fcntl::Flock::lock(lock_file, nix::fcntl::FlockArg::LockExclusiveNonblock)
    else {
        tracing::debug!("a different daemon has the lock");
        return Ok(());
    };
    let _ = lock.set_len(0);
    let _ = write!(*lock, "{}", std::process::id());

    let config = Config::load().unwrap_or_else(|e| {
        tracing::error!("config: {e:#}; the defaults are used");
        Config::default()
    });

    let notify_cmd = self_command(tmux.socket(), "_notify");
    let hooked_pid = install_hooks(&tmux, &notify_cmd)?;

    let socket_path = proto::socket_path(tmux.socket());
    let listener = server::bind(&socket_path)?;
    let (tx, rx) = mpsc::channel();
    server::serve(listener, tx.clone());

    let status_dir = config.status_dir(tmux.socket());
    let status_tx = tx.clone();
    let _watcher = status::inbox::watch(&status_dir, move || {
        let _ = status_tx.send(Msg::Status);
    })
    .map_err(|e| tracing::error!("cannot watch {}: {e:#}", status_dir.display()))
    .ok();

    let git_tx = tx.clone();
    let git_tx = git::worker(move |statuses| {
        let _ = git_tx.send(Msg::Git(statuses));
    });

    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGHUP,
    ])?;
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            let _ = tx.send(Msg::Shutdown);
        }
    });

    let mut daemon = Daemon {
        sidebar_cmd: self_command(tmux.socket(), "_sidebar"),
        placeholder_cmd: self_command(tmux.socket(), "_placeholder"),
        notify_cmd,
        hooked_pid,
        tmux,
        config,
        clients: HashMap::new(),
        inbox: status::Inbox::new(status_dir),
        locations: Default::default(),
        hostname: agents::view::hostname(),
        published: SnapshotMsg::default(),
        idle_since: None,
        pane_map: None,
        git: Default::default(),
        git_tx,
        git_dirs: Vec::new(),
        picker: None,
        passed: false,
    };
    tracing::info!(pid = std::process::id(), "daemon started");
    let result = daemon.main_loop(&rx);
    match &result {
        Ok(()) => tracing::info!("daemon stopped"),
        Err(TmuxError::ServerGone) => tracing::info!("the tmux server is gone: stop"),
        Err(e) => tracing::error!("daemon stopped: {e}"),
    }

    let _ = tmux_run(&daemon.tmux, &hooks::remove_cmds());
    let _ = std::fs::remove_file(&socket_path);
    drop(lock);
    match result {
        Ok(()) | Err(TmuxError::ServerGone) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
