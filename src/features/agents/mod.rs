//! Agents: `new`, `ls`, `pane`, kill, and the picker.

pub mod adopt;
pub mod popup;
pub mod view;
pub mod worktree;

use crate::config::Config;
use crate::domain::{Agent, AgentId, Kind, Location, home_session_name};
use crate::proto::{self, Conn, Request};
use crate::tmux::{
    RealTmux, Snapshot, Tag, Tmux, TmuxCmd, TmuxError, apply, options, snapshot::snapshot,
};
use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

const AGENT_ENV: &str = "KMUX_AGENT";
const STATUS_DIR_ENV: &str = "KMUX_STATUS_DIR";

/// The agent directory: `dir` or the current directory, as its worktree root.
pub fn locate(dir: Option<&Path>) -> Result<Location> {
    let dir = match dir {
        Some(dir) => dir.to_path_buf(),
        None => std::env::current_dir().context("no current directory")?,
    };
    Ok(Location::resolve(&dir)?)
}

/// A snapshot. No tmux server is the same as no pane.
fn snapshot_or_empty(tmux: &dyn Tmux) -> Result<Snapshot> {
    match snapshot(tmux) {
        Ok(snap) => Ok(snap),
        Err(TmuxError::ServerGone) => Ok(Snapshot::default()),
        Err(e) => Err(e.into()),
    }
}

/// The command that makes the home session of a new agent.
pub fn new_session_cmd(
    snap: &Snapshot,
    config: &Config,
    kind: Kind,
    location: &Location,
    sandbox: bool,
) -> TmuxCmd {
    let id = AgentId::new(kind, &location.dir);
    let command = match config.sandbox_command(kind) {
        Some(command) if sandbox => command,
        _ => config.command(kind),
    };
    let base = home_session_name(kind, location, sandbox);
    let used = |name: &str| snap.panes.iter().any(|p| p.session_name == name);
    let mut name = base.clone();
    let mut n = 2;
    while used(&name) {
        name = format!("{base} ({n})");
        n += 1;
    }
    let dir = location.dir.display().to_string();
    let mut tags = vec![
        Tag::pane(options::AGENT, id.as_str()),
        Tag::pane(options::KIND, kind.as_str()),
        Tag::pane(options::DIR, dir.clone()),
    ];
    if sandbox {
        tags.push(Tag::pane(options::SANDBOX, config.sandbox_name.clone()));
    }
    // tmux expands formats in the values of `-s` and `-c`.
    let literal = |value: &str| value.replace('#', "##");
    TmuxCmd::creating(
        [
            "new-session".to_string(),
            "-d".into(),
            "-s".into(),
            literal(&name),
            "-c".into(),
            literal(&dir),
            "-e".into(),
            format!("{AGENT_ENV}={id}"),
            "-e".into(),
            format!("{STATUS_DIR_ENV}={}", config.status_dir().display()),
        ],
        command,
        tags,
    )
}

/// Start an agent, or find the agent that runs. `sandbox`: a new agent runs
/// the `sandbox_command` of the config.
pub fn start(
    tmux: &RealTmux,
    config: &Config,
    kind: Kind,
    dir: Option<&Path>,
    sandbox: bool,
) -> Result<AgentId> {
    if sandbox && config.sandbox_command(kind).is_none() {
        bail!("the config has no sandbox_command for {kind}");
    }
    let location = locate(dir)?;
    let id = AgentId::new(kind, &location.dir);
    let mut snap = snapshot_or_empty(tmux)?;
    // An agent that `agents` started is the agent of its directory.
    let adopt = adopt::cmds(&snap);
    if !adopt.is_empty() {
        apply(tmux, &adopt)?;
        snap = snapshot_or_empty(tmux)?;
    }
    if snap.agent(&id).is_none() {
        let cmd = new_session_cmd(&snap, config, kind, &location, sandbox);
        // A command that is not installed stops at once: its pane is gone
        // before or after the options are set.
        let gone = match apply(tmux, &[cmd]) {
            Ok(_) => {
                std::thread::sleep(Duration::from_millis(200));
                snapshot_or_empty(tmux)?.agent(&id).is_none()
            }
            Err(TmuxError::Failed(e)) if e.contains("find pane") || e.contains("no such pane") => {
                true
            }
            // The agent was the only session: the server stopped with it.
            Err(TmuxError::ServerGone) => true,
            Err(e) => return Err(e).context("cannot start the agent"),
        };
        if gone {
            bail!("the agent command of {kind} stopped at once");
        }
    }
    Ok(id)
}

/// `start`, then ask the daemon to show the agent.
pub fn launch(
    tmux: &RealTmux,
    config: &Config,
    kind: Kind,
    dir: Option<&Path>,
    sandbox: bool,
) -> Result<AgentId> {
    let id = start(tmux, config, kind, dir, sandbox)?;
    proto::call(
        tmux.socket(),
        &Request::Show {
            agent: Some(id.clone()),
            next: false,
            prev: false,
            focus: true,
        },
    )?;
    Ok(id)
}

/// `kmux show [--focus] <id|next|prev>`.
pub fn show(tmux: &RealTmux, target: &str, focus: bool) -> Result<()> {
    let (agent, next, prev) = match target {
        "next" => (None, true, false),
        "prev" => (None, false, true),
        id => (Some(AgentId::parse(id)?), false, false),
    };
    proto::call(
        tmux.socket(),
        &Request::Show {
            agent,
            next,
            prev,
            focus,
        },
    )?;
    Ok(())
}

/// The agents: from the daemon if it runs, else from tmux (with no status).
pub fn list(tmux: &RealTmux) -> Result<Vec<Agent>> {
    if let Ok(mut conn) = Conn::connect(tmux.socket())
        && let Ok(snapshot) = conn.subscribe()
    {
        return Ok(snapshot.agents);
    }
    let snap = snapshot_or_empty(tmux)?;
    Ok(view::build(
        &snap,
        &mut view::Locations::default(),
        &view::hostname(),
    ))
}

/// `kmux ls [--json]`.
pub fn ls(tmux: &RealTmux, json: bool, out: &mut impl Write) -> Result<()> {
    let agents = list(tmux)?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&agents)?)?;
        return Ok(());
    }
    for agent in agents {
        let status = agent.status.map_or("-", |s| s.as_str());
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            agent.id, status, agent.pane, agent.title
        )?;
    }
    Ok(())
}

/// `kmux pane <kind> [dir]`.
pub fn pane(tmux: &RealTmux, kind: Kind, dir: Option<&Path>, out: &mut impl Write) -> Result<()> {
    let id = AgentId::new(kind, &locate(dir)?.dir);
    let snap = snapshot_or_empty(tmux)?;
    let Some(pane) = snap.agent(&id) else {
        bail!("no agent {id}");
    };
    writeln!(out, "{}", pane.id)?;
    Ok(())
}

/// Daemon handler: the commands that stop an agent.
pub fn kill_cmds(snap: &Snapshot, id: &AgentId) -> Vec<TmuxCmd> {
    snap.agent(id)
        .map(|pane| TmuxCmd::kill_pane(&pane.id))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::snapshot::fixture;

    #[test]
    fn new_session_has_name_environment_and_options() {
        let tmp = tempfile::tempdir().unwrap();
        let location = Location::resolve(tmp.path()).unwrap();
        let config = Config::default();
        let cmd = new_session_cmd(&Snapshot::default(), &config, Kind::Pi, &location, false);
        let dir = location.dir.display().to_string();
        assert_eq!(cmd.args[..3], ["new-session", "-d", "-s"]);
        assert!(cmd.args[3].starts_with("[PI]"));
        assert!(cmd.args.contains(&format!("KMUX_AGENT=pi:{dir}")));
        assert!(
            cmd.args
                .iter()
                .any(|a| a.starts_with("KMUX_STATUS_DIR=/tmp/kmux-"))
        );
        assert_eq!(cmd.args.last().unwrap(), "pi");
        assert_eq!(
            cmd.tags,
            vec![
                Tag::pane(options::AGENT, format!("pi:{dir}")),
                Tag::pane(options::KIND, "pi"),
                Tag::pane(options::DIR, dir),
            ]
        );
    }

    #[test]
    fn a_number_sign_in_the_directory_is_no_tmux_format() {
        let tmp = tempfile::tempdir().unwrap();
        let sharp = tmp.path().join("C#Samples");
        std::fs::create_dir(&sharp).unwrap();
        let location = Location::resolve(&sharp).unwrap();
        let config = Config::default();
        let cmd = new_session_cmd(&Snapshot::default(), &config, Kind::Pi, &location, false);
        let dir = location.dir.display().to_string();
        assert!(cmd.args[3].contains("C##Samples"), "{}", cmd.args[3]);
        assert_eq!(cmd.args[4..6], ["-c".to_string(), dir.replace('#', "##")]);
        assert!(cmd.args.contains(&format!("KMUX_AGENT=pi:{dir}")));
        assert_eq!(cmd.tags[2], Tag::pane(options::DIR, dir));
    }

    #[test]
    fn a_sandboxed_agent_has_the_mark_the_option_and_its_command() {
        let tmp = tempfile::tempdir().unwrap();
        let location = Location::resolve(tmp.path()).unwrap();
        let config =
            Config::parse("agents:\n  pi:\n    command: pi\n    sandbox_command: srt-pi\n")
                .unwrap();
        let cmd = new_session_cmd(&Snapshot::default(), &config, Kind::Pi, &location, true);
        assert!(cmd.args[3].starts_with("[PI][*]"), "{}", cmd.args[3]);
        assert_eq!(cmd.args.last().unwrap(), "srt-pi");
        assert_eq!(
            cmd.tags.last().unwrap(),
            &Tag::pane(options::SANDBOX, "srt")
        );
    }

    #[test]
    fn a_used_session_name_gets_a_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let location = Location::resolve(tmp.path()).unwrap();
        let mut old = fixture::pane("%1", "$1", "@1");
        old.session_name = home_session_name(Kind::Pi, &location, false);
        let snap = Snapshot {
            panes: vec![old.clone()],
            clients: vec![],
            workmux_optout: vec![],
            slot_tty: None,
        };
        let cmd = new_session_cmd(&snap, &Config::default(), Kind::Pi, &location, false);
        assert_eq!(cmd.args[3], format!("{} (2)", old.session_name));
    }

    #[test]
    fn kill_targets_the_pane_of_the_agent() {
        let snap = Snapshot {
            panes: vec![fixture::agent("%4", "$b", "pi:/b")],
            clients: vec![],
            workmux_optout: vec![],
            slot_tty: None,
        };
        let cmds = kill_cmds(&snap, &AgentId::parse("pi:/b").unwrap());
        assert_eq!(cmds[0].args, ["kill-pane", "-t", "%4"]);
        assert!(kill_cmds(&snap, &AgentId::parse("pi:/c").unwrap()).is_empty());
    }
}
