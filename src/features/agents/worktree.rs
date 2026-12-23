//! A new git worktree for the picker: plain `git worktree add`.
//!
//! Deprecated: worktrunk (`wt`) manages the worktrees. Do not add functions
//! here.

use crate::domain::Location;
use crate::features::git::command as git;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// The directory of the worktree `name`: `<main worktree>.<name>`, beside the
/// main worktree. `/` in the name becomes `-`.
pub fn path(main: &Path, name: &str) -> PathBuf {
    let mut dir = main.as_os_str().to_os_string();
    dir.push(".");
    dir.push(name.replace('/', "-"));
    PathBuf::from(dir)
}

/// Make the worktree `name` in the project of `dir`, on the branch `name`.
/// The branch is new if it does not exist. Returns the worktree directory.
#[deprecated(note = "use worktrunk: `wt switch --create <name>`")]
pub fn add(dir: &Path, name: &str) -> Result<PathBuf> {
    let main = Location::resolve(dir)?.main;
    if !main.join(".git").exists() {
        bail!("{} is not in a git repository", dir.display());
    }
    let path = path(&main, name);
    if path.exists() {
        bail!("{} exists", path.display());
    }
    let branch = git(&main)
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .status()
        .context("cannot run git")?
        .success();
    let mut cmd = git(&main);
    cmd.args(["worktree", "add"]);
    if branch {
        cmd.arg(&path).arg(name);
    } else {
        cmd.args(["-b", name]).arg(&path);
    }
    let out = cmd.output().context("cannot run git")?;
    if !out.status.success() {
        bail!("git: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(path)
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::*;

    #[test]
    fn the_worktree_is_beside_the_main_worktree() {
        assert_eq!(
            path(Path::new("/g/app"), "feat/login"),
            Path::new("/g/app.feat-login")
        );
    }

    #[test]
    fn add_makes_a_worktree_with_a_new_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("app");
        std::fs::create_dir(&main).unwrap();
        let run = |args: &[&str]| {
            let ok = git(&main)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        run(&["init", "-q"]);
        run(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let sub = main.join("src");
        std::fs::create_dir(&sub).unwrap();
        let made = add(&sub, "feat").unwrap();
        assert!(made.ends_with("app.feat"), "{made:?}");
        assert!(made.join(".git").is_file());
        let location = Location::resolve(&made).unwrap();
        assert_eq!(location.worktree.as_deref(), Some("app.feat"));
        // The directory exists.
        assert!(add(&main, "feat").is_err());
        assert!(add(tmp.path(), "x").is_err());
    }
}
