//! kitty: the sidebar and the slot as two kitty windows (splits), with
//! kitty remote control (`kitty @`).

use crate::config::Width;
use crate::proto::KittyWindow;
use crate::tmux::options;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::{Command, Stdio};

/// The kitty window of this process, if kitty has remote control on a socket.
pub fn window() -> Option<KittyWindow> {
    let var = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
    Some(KittyWindow {
        listen_on: var("KITTY_LISTEN_ON")?,
        window_id: var("KITTY_WINDOW_ID")?,
    })
}

pub fn focus_args(window: &KittyWindow) -> Vec<String> {
    vec![
        "@".to_string(),
        "--to".to_string(),
        window.listen_on.clone(),
        "focus-window".to_string(),
        "--match".to_string(),
        format!("id:{}", window.window_id),
    ]
}

/// Give the keyboard focus to a kitty window. This does not wait.
pub fn focus(window: &KittyWindow) {
    let child = Command::new("kitty")
        .args(focus_args(window))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => tracing::warn!("cannot run kitty: {e}"),
    }
}

/// The percentage of the window that the new split gets, so that the
/// sidebar keeps `sidebar` columns of `columns`.
pub fn bias(columns: u16, sidebar: u16) -> f32 {
    if columns <= sidebar {
        return 50.0;
    }
    (f32::from(columns - sidebar) * 100.0 / f32::from(columns)).clamp(10.0, 90.0)
}

/// `kitty @ launch`: a split to the right of this window that runs
/// `kmux slot` against the same tmux server. The split gets `bias` percent
/// of the width. The focus stays here.
pub fn launch_args(exe: &str, tmux_socket: &Path, bias: f32) -> Vec<String> {
    vec![
        "@".to_string(),
        "launch".to_string(),
        "--location=vsplit".to_string(),
        format!("--bias={bias:.1}"),
        "--keep-focus".to_string(),
        "--cwd=current".to_string(),
        "--env".to_string(),
        format!("{}={}", options::SOCKET_ENV, tmux_socket.display()),
        exe.to_string(),
        "slot".to_string(),
    ]
}

/// This terminal is a kitty window.
pub fn is_window() -> bool {
    std::env::var_os("KITTY_WINDOW_ID").is_some()
}

/// `layout: kitty`: open the slot in a split to the right of this kitty
/// window. The caller then opens the UI in this window.
pub fn launch(tmux_socket: &Path, sidebar_width: Width) -> Result<()> {
    if !is_window() {
        bail!("this terminal is not a kitty window");
    }
    let exe = crate::domain::self_exe().context("no path of this program")?;
    let (columns, _) = crossterm::terminal::size().context("no terminal size")?;
    let args = launch_args(
        &exe.display().to_string(),
        tmux_socket,
        bias(columns, sidebar_width.columns(columns)),
    );
    let status = Command::new("kitty")
        .args(args)
        .stdout(Stdio::null())
        .status()
        .context("cannot run kitty")?;
    if !status.success() {
        bail!(
            "kitty cannot make the split: it needs `allow_remote_control` and the `splits` layout"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_split_leaves_the_sidebar_width() {
        assert_eq!(bias(200, 40), 80.0);
        assert_eq!(bias(80, 30), 62.5);
        assert_eq!(bias(30, 30), 50.0);
        assert_eq!(bias(31, 30), 10.0);
    }
}
