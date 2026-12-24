//! kmux: parse arguments, call one slice.

#![forbid(unsafe_code)]

mod cli;
mod config;
mod domain;
mod features;
mod proto;
mod theme;
mod tmux;

use anyhow::Result;
use clap::Parser;
use cli::{Cli, Command, DaemonCommand};
use config::{Config, Layout};
use features::{agents, attach, daemon, kitty, open, sidebar, slot, status};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use tmux::RealTmux;

/// `$XDG_STATE_HOME/kmux`, or `~/.local/state/kmux`.
fn state_dir() -> Option<PathBuf> {
    match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir).join("kmux")),
        None => home::home_dir().map(|h| h.join(".local/state/kmux")),
    }
}

/// Log to `<state dir>/daemon.log`. `KMUX_LOG` sets the level.
fn init_log() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let dir = state_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let (writer, guard) =
        tracing_appender::non_blocking(tracing_appender::rolling::never(dir, "daemon.log"));
    let level = std::env::var("KMUX_LOG").unwrap_or_else(|_| "info".to_string());
    let filter = tracing_subscriber::EnvFilter::try_new(level)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .init();
    Some(guard)
}

/// `kmux _notify`: one frame to the daemon. It never starts the daemon and
/// always exits with 0.
fn notify(tmux: &RealTmux) {
    if let Ok(mut conn) = proto::Conn::connect(tmux.socket()) {
        let _ = conn.send(&proto::Request::Notify);
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let mut out = std::io::stdout();
    // `status` runs in agent hooks, maybe in a sandbox: no tmux, no socket.
    if let Some(Command::Status { state }) = &cli.command {
        status::command(state)?;
        return Ok(ExitCode::SUCCESS);
    }
    let tmux = RealTmux::from_env();
    match cli.command {
        None => {
            let config = Config::load()?;
            // Before the split: `kmux slot` in it makes the UI session too.
            let slot_terminal = open::ensure(&tmux)?;
            // A terminal that is not a kitty window gets the tmux layout. A
            // tmux pane is not one, but it inherits `KITTY_WINDOW_ID`.
            if config.layout == Layout::Kitty
                && !slot_terminal
                && kitty::is_window()
                && !tmux::inside(tmux.socket())
            {
                kitty::launch(tmux.socket(), config.sidebar.width())?;
            }
            open::attach(&tmux)?;
        }
        Some(Command::New { kind, dir, sandbox }) => {
            let id = agents::launch(&tmux, &Config::load()?, kind, dir.as_deref(), sandbox)?;
            writeln!(out, "{id}")?;
        }
        Some(Command::Attach { kind, dir }) => attach::run(&tmux, kind, dir.as_deref())?,
        Some(Command::Slot) => {
            open::ensure(&tmux)?;
            slot::terminal::run(&tmux, &Config::load().unwrap_or_default(), kitty::window())?;
        }
        Some(Command::Show { target, focus, ui }) => {
            if ui {
                open::ensure(&tmux)?;
            }
            agents::show(&tmux, &target, focus)?;
        }
        Some(Command::Ls { json }) => agents::ls(&tmux, json, &mut out)?,
        Some(Command::Pane { kind, dir }) => agents::pane(&tmux, kind, dir.as_deref(), &mut out)?,
        Some(Command::Status { .. }) => {}
        Some(Command::Setup { check }) => {
            if !status::setup::run(check, &mut out)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Some(Command::Daemon {
            command: DaemonCommand::Stop,
        }) => {
            let text = if proto::client::stop(tmux.socket())? {
                "the daemon stopped"
            } else {
                "no daemon runs"
            };
            writeln!(out, "{text}")?;
        }
        Some(Command::Daemon {
            command: DaemonCommand::Restart,
        }) => {
            let text = if proto::client::stop(tmux.socket())? {
                proto::client::connect_or_start(tmux.socket())?;
                "the daemon started again"
            } else {
                "no daemon runs"
            };
            writeln!(out, "{text}")?;
        }
        Some(Command::Sidebar) => {
            // A config that does not parse must not stop the sidebar.
            let config = Config::load().unwrap_or_default();
            sidebar::run(tmux.socket(), config.sidebar)?;
        }
        Some(Command::RunDaemon) => {
            let _guard = init_log();
            // The standard error of the daemon is `/dev/null`.
            if let Err(e) = daemon::run(tmux) {
                tracing::error!("the daemon stopped: {e:#}");
                if matches!(e.downcast_ref(), Some(tmux::TmuxError::ServerGone)) {
                    return Ok(ExitCode::from(proto::client::NO_SERVER_STATUS));
                }
                return Err(e);
            }
        }
        Some(Command::Notify) => notify(&tmux),
        Some(Command::Placeholder) => {
            // A config that does not parse must not stop the slot pane.
            slot::placeholder::run(&tmux, &Config::load().unwrap_or_default())?;
        }
        Some(Command::Pick) => {
            if !agents::popup::run(&tmux, &Config::load()?)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Some(Command::OpenPopup) => {
            proto::call(tmux.socket(), &proto::Request::Picker { close: false })?
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let quiet = matches!(cli.command, Some(Command::Notify));
    match run(cli) {
        Ok(code) => code,
        Err(_) if quiet => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "kmux: {e:#}");
            ExitCode::FAILURE
        }
    }
}
