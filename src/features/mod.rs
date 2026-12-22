//! Vertical slices. A slice uses `domain`, `config`, `tmux` and `proto`, and
//! not a different slice. The exception is `daemon`, which calls the handler
//! of each slice.

pub mod agents;
pub mod attach;
pub mod daemon;
pub mod git;
pub mod kitty;
pub mod open;
pub mod sidebar;
pub mod slot;
pub mod status;
