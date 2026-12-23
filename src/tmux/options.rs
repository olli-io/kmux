//! The names of the tmux user options (section 4.5).

pub const AGENT: &str = "@kmux_agent";
pub const KIND: &str = "@kmux_kind";
pub const DIR: &str = "@kmux_dir";
pub const ROLE: &str = "@kmux_role";
pub const SEEN: &str = "@kmux_seen";
/// The sandbox of the agent, for example `srt`. Absent: no sandbox.
pub const SANDBOX: &str = "@kmux_sandbox";
pub const UI: &str = "@kmux_ui";
/// `1` on a session that kmux made for an agent, or that had one: the panes
/// that the user opens in it are not agents.
pub const HOME: &str = "@kmux_home";

pub const ROLE_SIDEBAR: &str = "sidebar";
pub const ROLE_SLOT: &str = "slot";
/// The slot pane of a kmux that moved agent panes. It is read as `slot`.
pub const ROLE_SLOT_OLD: &str = "placeholder";

/// The name of the UI session and of its window.
pub const UI_SESSION: &str = "kmux";

pub use crate::domain::TMUX_SOCKET_ENV as SOCKET_ENV;

/// workmux marks its sidebar pane with this pane option (value `sidebar`).
pub const WORKMUX_ROLE: &str = "@workmux_role";
/// The global workmux option with the session ids that get no workmux sidebar.
pub const WORKMUX_OPTOUT: &str = "@workmux_sidebar_optout_sessions";
