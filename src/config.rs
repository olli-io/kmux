//! `~/.config/kmux/config.yaml`. Each key has a default in the binary.

use crate::domain::Kind;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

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
    /// Columns.
    pub width: u16,
    pub icons: IconStyle,
    /// The vertical position of the list.
    pub align: Align,
    /// A key and its shell command. The command runs in `sh`, in the
    /// directory of the selected agent. It replaces a built-in key.
    pub keys: BTreeMap<char, Key>,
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
    /// The text for the list of the keys.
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

/// The vertical position of the list in the sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    Top,
    #[default]
    Middle,
    Bottom,
}

/// The glyphs of the state icons.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IconStyle {
    /// Quadrant blocks, 2 columns.
    #[default]
    Blocks,
    /// Braille dots, 3 columns.
    Braille,
    /// Braille dots, 2 columns.
    BrailleNarrow,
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
            width: 56,
            icons: IconStyle::default(),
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
        anyhow::ensure!(
            config.sidebar.width >= 10,
            "sidebar.width must be 10 or more"
        );
        Ok(config)
    }

    pub fn status_dir(&self) -> PathBuf {
        expand(&self.status_dir)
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

    /// The command of a bare agent.
    pub fn command(&self, kind: Kind) -> &str {
        let default = match kind {
            Kind::Claude => "claude --continue || claude",
            Kind::Opencode => "opencode --continue || opencode",
            Kind::Pi => "pi",
        };
        self.agent(kind).command.as_deref().unwrap_or(default)
    }

    /// The command of a sandboxed agent, if the config has one.
    pub fn sandbox_command(&self, kind: Kind) -> Option<&str> {
        self.agent(kind).sandbox_command.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let config = Config::parse("").unwrap();
        assert_eq!(config.sidebar.width, 56);
        assert_eq!(config.layout, Layout::Tmux);
        assert_eq!(
            Config::parse("layout: kitty\n").unwrap().layout,
            Layout::Kitty
        );
        assert!(Config::parse("layout: splits\n").is_err());
        assert_eq!(config.sidebar.icons, IconStyle::Blocks);
        assert!(Config::parse("sidebar:\n  icons: emoji\n").is_err());
        assert_eq!(
            Config::parse("sidebar:\n  icons: braille-narrow\n")
                .unwrap()
                .sidebar
                .icons,
            IconStyle::BrailleNarrow
        );
        assert_eq!(config.sidebar.align, Align::Middle);
        assert_eq!(
            Config::parse("sidebar:\n  align: bottom\n")
                .unwrap()
                .sidebar
                .align,
            Align::Bottom
        );
        assert!(Config::parse("sidebar:\n  align: center\n").is_err());
        assert!(config.sidebar.keys.is_empty());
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
        assert_eq!(config.command(Kind::Pi), "pi");
        assert!(
            config
                .status_dir()
                .to_string_lossy()
                .ends_with(&format!("kmux-{}/status", nix::unistd::getuid()))
        );
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let config = Config::parse(
            "sidebar:\n  width: 40\nagents:\n  claude:\n    command: \"srt claude\"\n",
        )
        .unwrap();
        assert_eq!(config.sidebar.width, 40);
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
            assert_eq!(Config::parse(text).unwrap().sidebar.width, 56, "{text:?}");
        }
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        assert!(Config::parse("sidebr:\n  width: 40\n").is_err());
    }
}
