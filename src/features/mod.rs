//! Vertical slices. A slice uses `domain`, `config`, `tmux` and `proto`, and
//! not a different slice. The exceptions:
//!
//! - `daemon` calls the handler of each slice.
//! - `slot` runs the picker (`agents::popup`) and uses `kitty`.
//! - `agents` makes a worktree with worktrunk, and uses the git command of
//!   `git` to find its branch.
//! - `status` finds the agent of a pane with `agents::adopt`, which writes its
//!   files with `status::make_private_dir` and `status::write_atomic`.

pub mod agents;
pub mod attach;
pub mod daemon;
pub mod git;
pub mod kitty;
pub mod open;
pub mod sidebar;
pub mod slot;
pub mod status;
