//! clap definitions only.

use crate::domain::Kind;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Shows AI coding agents in tmux: one sidebar, one agent pane.
///
/// With no command: open the UI (start the daemon, make the UI session if
/// necessary, then attach or switch-client to it). With `layout: kitty` in
/// the config, the slot is a kitty split to the right.
#[derive(Parser)]
#[command(name = "kmux", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start an agent, or show it if it runs
    New {
        /// claude, opencode or pi
        kind: Kind,
        /// Default: the current directory
        dir: Option<PathBuf>,
        /// Run the `sandbox_command` of the config
        #[arg(long)]
        sandbox: bool,
    },
    /// The picker in this terminal: agents and projects. The exit status
    /// is 1 if it showed no agent
    Pick,
    /// Show the picker in the slot. `Esc` puts the agent back
    #[command(name = "popup")]
    OpenPopup,
    /// Attach this terminal to the home session
    Attach { kind: Kind, dir: Option<PathBuf> },
    /// Put an agent in the slot (for tmux key bindings)
    Show {
        /// An agent id, `next` or `prev`
        target: String,
        /// Make the agent pane the active pane of the UI window
        #[arg(long)]
        focus: bool,
        /// Make the UI session first if it does not exist
        #[arg(long)]
        ui: bool,
    },
    /// Be the slot in this terminal (the right split of two terminals)
    Slot,
    /// List the agents
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Print the pane id of the agent
    Pane { kind: Kind, dir: Option<PathBuf> },
    /// Report the agent status (for agent hooks)
    Status {
        #[arg(value_parser = ["working", "waiting", "done", "paused", "clear"])]
        state: String,
    },
    /// Install the agent hooks
    Setup {
        /// Only report the state
        #[arg(long)]
        check: bool,
    },
    /// Control the daemon
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    #[command(name = "_sidebar", hide = true)]
    Sidebar,
    #[command(name = "_daemon", hide = true)]
    RunDaemon,
    #[command(name = "_notify", hide = true)]
    Notify,
    #[command(name = "_placeholder", hide = true)]
    Placeholder,
}

#[derive(Subcommand)]
pub enum DaemonCommand {
    /// Stop the daemon
    Stop,
    /// Stop the daemon and start the installed one, if a daemon runs
    Restart,
}
