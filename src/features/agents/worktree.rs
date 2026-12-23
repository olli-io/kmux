//! The git worktrees of the picker, with worktrunk: a new one (`wt switch
//! --create`), and the removal of one (`wt remove`).

use crate::domain::Location;
use crate::features::git::command as git;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The answer of `wt switch --format json`.
#[derive(Deserialize)]
struct Switched {
    path: PathBuf,
}

/// Make the worktree of the branch `name` in the project of `dir`, with
/// worktrunk. The branch is new if it does not exist. Returns the worktree
/// directory: the config of worktrunk gives it (`worktree-path`). A worktree
/// that exists is not an error.
///
/// `--yes`: the picker cannot show the approval prompt of the project hooks.
/// `--no-cd`: `wt` cannot change the directory of kmux.
pub fn add(dir: &Path, name: &str) -> Result<PathBuf> {
    let main = Location::resolve(dir)?.main;
    if !main.join(".git").exists() {
        bail!("{} is not in a git repository", dir.display());
    }
    let branch = git(&main)
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .status()
        .context("cannot run git")?
        .success();
    let mut cmd = Command::new("wt");
    cmd.arg("-C")
        .arg(&main)
        .args(["--yes", "switch", "--no-cd", "--format", "json"]);
    if !branch {
        cmd.arg("--create");
    }
    let out = cmd
        .arg(name)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .output()
        .context("cannot run wt (worktrunk)")?;
    if !out.status.success() {
        bail!("wt: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let switched: Switched =
        serde_json::from_slice(&out.stdout).context("wt gave no worktree path")?;
    Ok(switched.path)
}

/// Remove the linked worktree `dir` with worktrunk. `wt` also deletes the
/// branch if it adds no changes to the default branch. `wt` refuses a
/// worktree that has uncommitted changes: `force` removes it, and the changes
/// are lost.
///
/// `--yes`: the picker cannot show the approval prompt of the project hooks.
/// `--foreground`: the worktree is gone when this function returns.
pub fn remove(dir: &Path, force: bool) -> Result<()> {
    let location = Location::resolve(dir)?;
    if location.worktree.is_none() || location.dir != dir {
        bail!("{} is not a linked worktree", dir.display());
    }
    let mut cmd = Command::new("wt");
    cmd.arg("-C")
        .arg(&location.main)
        .args(["--yes", "remove", "--foreground"]);
    if force {
        cmd.arg("--force");
    }
    let out = cmd
        .arg(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .output()
        .context("cannot run wt (worktrunk)")?;
    if !out.status.success() {
        bail!("wt: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_makes_a_worktree_with_a_new_branch() {
        if Command::new("wt").arg("--version").output().is_err() {
            eprintln!("no wt (worktrunk): skipped");
            return;
        }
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
        assert!(made.join(".git").is_file(), "{made:?}");
        let location = Location::resolve(&made).unwrap();
        assert_eq!(location.main, main.canonicalize().unwrap());
        assert!(location.worktree.is_some());
        // The worktree exists: the same directory.
        assert_eq!(add(&main, "feat").unwrap(), made);
        // A branch that exists gets a worktree.
        run(&["branch", "old"]);
        assert!(add(&main, "old").unwrap().join(".git").is_file());
        assert!(add(tmp.path(), "x").is_err());

        // The main worktree is not removed.
        assert!(remove(&main.canonicalize().unwrap(), false).is_err());
        // `wt` refuses a worktree with changes that are not committed.
        std::fs::write(made.join("file"), "x").unwrap();
        let refused = remove(&made, false).unwrap_err().to_string();
        assert!(refused.contains("uncommitted"), "{refused}");
        assert!(made.exists());
        remove(&made, true).unwrap();
        assert!(!made.exists());
    }
}
