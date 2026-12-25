//! `~/.config/kmux/config.yaml`. Each key has a default in the binary.

use crate::domain::Kind;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub layout: Layout,
    pub sidebar: Sidebar,
    status_dir: String,
    project_roots: Vec<String>,
    /// The name of the sandbox of `sandbox_command`, for the tile.
    pub sandbox_name: String,
    pub agents: Agents,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sidebar {
    width: Percent,
    /// Columns. The limits of `width`.
    min_width: u16,
    max_width: u16,
    /// The vertical position of the list.
    pub align: Align,
    /// A key and its shell command. The command runs in `sh`, in the
    /// directory of the selected agent. It replaces a built-in key.
    pub keys: BTreeMap<char, Key>,
}

/// A part of the terminal width: `20%`. A number with no `%` is an error: in
/// an old config it is a number of columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "serde_yaml::Value")]
pub struct Percent(u16);

impl Percent {
    const MIN: u16 = 10;
    const MAX: u16 = 90;
}

/// The width of the sidebar: a percentage with limits in columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Width {
    pub percent: Percent,
    pub min: u16,
    pub max: u16,
}

impl Width {
    /// The columns of the sidebar in a window of `total` columns.
    pub fn columns(self, total: u16) -> u16 {
        let columns = u32::from(total) * u32::from(self.percent.0) / 100;
        (columns as u16).max(self.min).min(self.max)
    }
}

impl Sidebar {
    pub fn width(&self) -> Width {
        Width {
            percent: self.width,
            min: self.min_width,
            max: self.max_width,
        }
    }
}

impl TryFrom<serde_yaml::Value> for Percent {
    type Error = String;

    fn try_from(value: serde_yaml::Value) -> Result<Self, String> {
        value
            .as_str()
            .and_then(|text| text.strip_suffix('%')?.trim().parse().ok())
            .filter(|n| (Self::MIN..=Self::MAX).contains(n))
            .map(Percent)
            .ok_or_else(|| {
                format!(
                    "the width must be a percentage from {}% to {}%, for example 20%",
                    Self::MIN,
                    Self::MAX
                )
            })
    }
}

/// Where `kmux` puts the slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// A tmux pane to the right of the sidebar.
    #[default]
    Tmux,
    /// A kitty split to the right of the sidebar (`kmux slot`).
    Kitty,
}

/// A key of `sidebar.keys`: `key: command`, or `key: {command, label}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "KeyForm")]
pub struct Key {
    pub command: String,
    /// The text for the list of the keys. Default: the command.
    pub label: Option<String>,
}

impl Key {
    pub fn text(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.command).trim()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum KeyForm {
    Command(String),
    Full(KeyFull),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyFull {
    command: String,
    #[serde(default)]
    label: Option<String>,
}

impl From<KeyForm> for Key {
    fn from(form: KeyForm) -> Self {
        match form {
            KeyForm::Command(command) => Key {
                command,
                label: None,
            },
            KeyForm::Full(full) => Key {
                command: full.command,
                label: full.label,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    Top,
    #[default]
    Middle,
    Bottom,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agents {
    pub claude: AgentConfig,
    pub opencode: AgentConfig,
    pub pi: AgentConfig,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// The command of a bare agent. `Config::command` has the defaults.
    pub command: Option<String>,
    /// The command of a sandboxed agent. The sandbox wrapper is part of it.
    pub sandbox_command: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            layout: Layout::default(),
            sidebar: Sidebar::default(),
            status_dir: "/tmp/kmux-$UID/status".to_string(),
            project_roots: vec!["~/git".to_string()],
            sandbox_name: "srt".to_string(),
            agents: Agents::default(),
        }
    }
}

impl Default for Sidebar {
    fn default() -> Self {
        Sidebar {
            width: Percent(20),
            min_width: 30,
            max_width: 60,
            align: Align::default(),
            keys: BTreeMap::new(),
        }
    }
}

/// Replace `~` at the start and `$UID`.
fn expand(path: &str) -> PathBuf {
    let path = path.replace("$UID", &nix::unistd::getuid().to_string());
    if let Some(home) = home::home_dir() {
        if path == "~" {
            return home;
        }
        if let Some(rest) = path.strip_prefix("~/") {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

pub fn config_path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home::home_dir()?.join(".config"),
    };
    Some(base.join("kmux/config.yaml"))
}

impl Config {
    pub fn load() -> Result<Self> {
        let Some(path) = config_path() else {
            return Ok(Config::default());
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("in {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: Config = serde_yaml::from_str(text)?;
        let Width { min, max, .. } = config.sidebar.width();
        anyhow::ensure!(min >= 10, "sidebar.min_width must be 10 or more");
        anyhow::ensure!(
            min <= max,
            "sidebar.min_width ({min}) must not be more than sidebar.max_width ({max})"
        );
        Ok(config)
    }

    /// The status directory of one tmux server. A daemon deletes the files of
    /// the agents that are not on its server, thus servers must not share it.
    pub fn status_dir(&self, tmux_socket: &Path) -> PathBuf {
        expand(&self.status_dir).join(crate::proto::instance(tmux_socket))
    }

    pub fn project_roots(&self) -> Vec<PathBuf> {
        self.project_roots.iter().map(|p| expand(p)).collect()
    }

    fn agent(&self, kind: Kind) -> &AgentConfig {
        match kind {
            Kind::Claude => &self.agents.claude,
            Kind::Opencode => &self.agents.opencode,
            Kind::Pi => &self.agents.pi,
        }
    }

    pub fn command(&self, kind: Kind) -> &str {
        let default = match kind {
            Kind::Claude => "claude --continue || claude",
            Kind::Opencode => "opencode --continue || opencode",
            Kind::Pi => "pi --continue || pi",
        };
        self.agent(kind).command.as_deref().unwrap_or(default)
    }

    pub fn sandbox_command(&self, kind: Kind) -> Option<&str> {
        self.agent(kind).sandbox_command.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_and_bad_values_fail() {
        assert_eq!(
            Config::parse("layout: kitty\n").unwrap().layout,
            Layout::Kitty
        );
        assert!(Config::parse("layout: splits\n").is_err());
        assert_eq!(
            Config::parse("sidebar:\n  align: bottom\n")
                .unwrap()
                .sidebar
                .align,
            Align::Bottom
        );
        assert!(Config::parse("sidebar:\n  align: center\n").is_err());
        let keys = Config::parse("sidebar:\n  keys:\n    g: lazygit\n")
            .unwrap()
            .sidebar
            .keys;
        assert_eq!(keys[&'g'].command, "lazygit");
        assert_eq!(keys[&'g'].text(), "lazygit");
        let keys = Config::parse(
            "sidebar:\n  keys:\n    g:\n      command: lazygit -p .\n      label: git\n    y:\n      command: yazi\n",
        )
        .unwrap()
        .sidebar
        .keys;
        assert_eq!(keys[&'g'].command, "lazygit -p .");
        assert_eq!(keys[&'g'].text(), "git");
        assert_eq!(keys[&'y'].text(), "yazi");
        assert!(Config::parse("sidebar:\n  keys:\n    g:\n      label: git\n").is_err());
        assert!(
            Config::parse("sidebar:\n  keys:\n    g:\n      command: x\n      labl: git\n")
                .is_err()
        );
        assert!(Config::parse("sidebar:\n  keys:\n    gg: lazygit\n").is_err());
        assert!(
            Config::default()
                .status_dir(Path::new("/s"))
                .parent()
                .unwrap()
                .ends_with(format!("kmux-{}/status", nix::unistd::getuid()))
        );
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let config = Config::parse(
            "sidebar:\n  width: 40%\nagents:\n  claude:\n    command: \"srt claude\"\n",
        )
        .unwrap();
        assert_eq!(config.sidebar.width, Percent(40));
        assert_eq!(config.command(Kind::Claude), "srt claude");
        assert_eq!(config.sandbox_command(Kind::Claude), None);
        let config =
            Config::parse("agents:\n  pi:\n    command: pi\n    sandbox_command: \"srt -c pi\"\n")
                .unwrap();
        assert_eq!(config.sandbox_command(Kind::Pi), Some("srt -c pi"));
        assert_eq!(config.sandbox_name, "srt");
        assert_eq!(
            config.command(Kind::Opencode),
            "opencode --continue || opencode"
        );
    }

    #[test]
    fn an_agent_with_no_command_has_the_default_command() {
        let config =
            Config::parse("agents:\n  claude:\n    sandbox_command: \"srt claude\"\n").unwrap();
        assert_eq!(config.command(Kind::Claude), "claude --continue || claude");
        assert_eq!(config.sandbox_command(Kind::Claude), Some("srt claude"));
    }

    #[test]
    fn a_file_with_no_keys_gives_the_defaults() {
        for text in ["", "\n  \n", "# sidebar:\n"] {
            assert_eq!(
                Config::parse(text).unwrap().sidebar.width,
                Percent(20),
                "{text:?}"
            );
        }
    }

    #[test]
    fn the_width_is_a_percentage() {
        for width in ["10%", "90%", "\"28%\""] {
            assert!(Config::parse(&format!("sidebar:\n  width: {width}\n")).is_ok());
        }
        for width in ["56", "9%", "91%", "-20%", "x%", "\"28\""] {
            let error = Config::parse(&format!("sidebar:\n  width: {width}\n")).unwrap_err();
            assert!(error.to_string().contains("percentage"), "{error}");
        }
    }

    #[test]
    fn the_width_has_limits_in_columns() {
        let width = Config::default().sidebar.width();
        assert_eq!(width.columns(80), 30);
        assert_eq!(width.columns(200), 40);
        assert_eq!(width.columns(400), 60);
        let parse = |text: &str| Config::parse(&format!("sidebar: {{{text}}}\n"));
        let width = parse("width: 90%, min_width: 10, max_width: 65535")
            .unwrap()
            .sidebar
            .width();
        assert_eq!(width.columns(5), 10);
        assert_eq!(width.columns(u16::MAX), 58981);
        let width = parse("min_width: 45, max_width: 45").unwrap().sidebar;
        assert_eq!(width.width().columns(200), 45);
        for text in [
            "min_width: 9",
            "min_width: 61",
            "max_width: 29",
            "max_width: 50%",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        assert!(Config::parse("sidebr:\n  width: 40%\n").is_err());
    }
}
