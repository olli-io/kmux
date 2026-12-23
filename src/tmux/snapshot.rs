//! `list-panes -a` + `list-clients` -> `Snapshot`, in one tmux invocation.

use super::{Tmux, TmuxCmd, TmuxError, options, run};
use crate::domain::{AgentId, Kind};
use std::path::PathBuf;

const SEP: char = '\u{1f}';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Sidebar,
    Slot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    pub session_id: String,
    /// The other sessions that have the window of this pane.
    pub other_sessions: Vec<String>,
    pub session_name: String,
    /// The start directory of the session.
    pub session_path: String,
    pub window_id: String,
    pub window_name: String,
    pub window_width: u16,
    pub window_height: u16,
    /// The window has the option `window-size manual`: `resize-window` set
    /// its size, and it does not follow a client.
    pub window_manual: bool,
    pub id: String,
    /// The terminal of the pane. A tmux client that runs in the pane has it
    /// as its terminal.
    pub tty: String,
    pub width: u16,
    pub height: u16,
    pub dead: bool,
    /// The active pane of its window.
    pub active: bool,
    pub agent: Option<AgentId>,
    pub role: Option<Role>,
    pub seen: u64,
    /// The window of this pane is the UI window.
    pub ui: bool,
    /// A sidebar pane of workmux. The workmux global hook adds one to each
    /// new session.
    pub workmux_sidebar: bool,
    /// The sandbox that the agent runs in, for example `srt`.
    pub sandbox: Option<String>,
    pub title: String,
}

impl Pane {
    /// A live pane of an agent.
    pub fn is_agent(&self) -> bool {
        self.agent.is_some() && self.role.is_none() && !self.dead
    }

    fn in_session(&self, session_id: &str) -> bool {
        self.session_id == session_id || self.other_sessions.iter().any(|s| s == session_id)
    }

    pub fn is_slot(&self) -> bool {
        self.role == Some(Role::Slot) && !self.dead
    }

    /// Kind and directory, from the id.
    pub fn kind_dir(&self) -> Option<(Kind, PathBuf)> {
        let (kind, dir) = self.agent.as_ref()?.as_str().split_once(':')?;
        Some((kind.parse().ok()?, PathBuf::from(dir)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub name: String,
    pub tty: String,
    pub session_id: String,
    pub activity: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub panes: Vec<Pane>,
    pub clients: Vec<Client>,
    /// The session ids in `@workmux_sidebar_optout_sessions`.
    pub workmux_optout: Vec<String>,
    /// The terminal of `kmux slot`, when one is registered with the daemon.
    /// It does not come from tmux: the daemon sets it. With it, the slot is
    /// the tmux client of that terminal, and the UI window has no slot pane.
    pub slot_tty: Option<String>,
}

/// The UI window.
#[derive(Debug)]
pub struct Ui<'a> {
    pub session_id: &'a str,
    pub window_id: &'a str,
    pub window_name: &'a str,
    pub window_width: u16,
    pub sidebar: Option<&'a Pane>,
    /// The panes of the UI window that are not the sidebar.
    pub others: Vec<&'a Pane>,
}

impl<'a> Ui<'a> {
    /// The pane in the slot, if the window has exactly one pane there.
    pub fn slot(&self) -> Option<&'a Pane> {
        match self.others.as_slice() {
            [pane] => Some(pane),
            _ => None,
        }
    }
}

impl Snapshot {
    pub fn ui(&self) -> Option<Ui<'_>> {
        let first = self.panes.iter().find(|p| p.ui)?;
        let in_window = || self.panes.iter().filter(|p| p.window_id == first.window_id);
        let sidebar = in_window().find(|p| p.role == Some(Role::Sidebar));
        let others = in_window()
            .filter(|p| sidebar.is_none_or(|s| s.id != p.id))
            .collect();
        Some(Ui {
            session_id: &first.session_id,
            window_id: &first.window_id,
            window_name: &first.window_name,
            window_width: first.window_width,
            sidebar,
            others,
        })
    }

    pub fn agents(&self) -> impl Iterator<Item = &Pane> {
        self.panes.iter().filter(|p| p.is_agent())
    }

    pub fn slots(&self) -> impl Iterator<Item = &Pane> {
        self.panes.iter().filter(|p| p.is_slot())
    }

    pub fn agent(&self, id: &AgentId) -> Option<&Pane> {
        self.agents().find(|p| p.agent.as_ref() == Some(id))
    }

    /// The tmux client of the terminal of `kmux slot`.
    pub fn slot_client(&self) -> Option<&Client> {
        let tty = self.slot_tty.as_deref()?;
        self.clients
            .iter()
            .find(|c| !c.tty.is_empty() && c.tty == tty)
    }

    /// The slot pane that is not in the UI window. It is in the home
    /// session of the agent on view, in the place of the agent pane.
    pub fn stand_in(&self) -> Option<&Pane> {
        self.slots().find(|p| !p.ui)
    }

    /// The agent on view: the agent pane in the UI window. With a terminal
    /// of `kmux slot`: the agent pane of the session that its client shows.
    pub fn on_view(&self) -> Option<&Pane> {
        if self.slot_tty.is_some() {
            let client = self.slot_client()?;
            return self.agents().find(|p| p.in_session(&client.session_id));
        }
        self.ui()?.slot().filter(|p| p.is_agent())
    }

    /// The home session of an agent pane. The agent pane in the UI window
    /// has its home where the stand-in is.
    pub fn home_session<'a>(&'a self, pane: &'a Pane) -> &'a str {
        match self.stand_in() {
            Some(stand_in) if pane.ui => &stand_in.session_id,
            _ => &pane.session_id,
        }
    }

    /// The clients of a session, and of the other sessions that have one of
    /// its windows.
    fn clients_of(&self, session_id: &str) -> impl Iterator<Item = &Client> {
        self.clients.iter().filter(move |c| {
            c.session_id == session_id
                || self
                    .panes
                    .iter()
                    .any(|p| p.session_id == session_id && p.in_session(&c.session_id))
        })
    }

    pub fn session_clients(&self, session_id: &str) -> u32 {
        self.clients_of(session_id).count() as u32
    }

    /// The clients of a session, without the client of the slot.
    pub fn external_clients(&self, session_id: &str) -> u32 {
        let slot = self.slot_client().map(|c| c.name.as_str());
        self.clients_of(session_id)
            .filter(|c| Some(c.name.as_str()) != slot)
            .count() as u32
    }
}

fn pane_format() -> String {
    let fields = [
        "#{session_id}",
        "#{session_name}",
        "#{session_path}",
        "#{window_id}",
        "#{window_name}",
        "#{window_width}",
        "#{window_height}",
        "#{window-size}",
        "#{pane_id}",
        "#{pane_tty}",
        "#{pane_width}",
        "#{pane_height}",
        "#{pane_dead}",
        "#{pane_active}",
        &format!("#{{{}}}", options::AGENT),
        &format!("#{{{}}}", options::ROLE),
        &format!("#{{{}}}", options::SEEN),
        &format!("#{{{}}}", options::UI),
        &format!("#{{{}}}", options::WORKMUX_ROLE),
        &format!("#{{{}}}", options::SANDBOX),
        "#{pane_title}",
    ];
    format!("P{SEP}{}", fields.join(&SEP.to_string()))
}

fn client_format() -> String {
    format!(
        "C{SEP}#{{client_name}}{SEP}#{{client_tty}}{SEP}#{{session_id}}{SEP}#{{client_activity}}"
    )
}

/// Parse the output of the snapshot invocation. A line that does not parse is
/// ignored.
pub fn parse(output: &str) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for line in output.lines() {
        let fields: Vec<&str> = line.splitn(22, SEP).collect();
        match fields.as_slice() {
            [
                "P",
                session_id,
                session_name,
                session_path,
                window_id,
                window_name,
                window_width,
                window_height,
                window_size,
                id,
                tty,
                width,
                height,
                dead,
                active,
                agent,
                role,
                seen,
                ui,
                workmux_role,
                sandbox,
                title,
            ] => {
                // tmux lists a pane one time for each session that has its
                // window (a session group, `link-window`).
                if let Some(pane) = snapshot.panes.iter_mut().find(|p| p.id == *id) {
                    pane.other_sessions.push(session_id.to_string());
                    continue;
                }
                snapshot.panes.push(Pane {
                    session_id: session_id.to_string(),
                    other_sessions: Vec::new(),
                    session_name: session_name.to_string(),
                    session_path: session_path.to_string(),
                    window_id: window_id.to_string(),
                    window_name: window_name.to_string(),
                    window_width: window_width.parse().unwrap_or(0),
                    window_height: window_height.parse().unwrap_or(0),
                    window_manual: *window_size == "manual",
                    id: id.to_string(),
                    tty: tty.to_string(),
                    width: width.parse().unwrap_or(0),
                    height: height.parse().unwrap_or(0),
                    dead: *dead == "1",
                    active: *active == "1",
                    agent: AgentId::parse(agent).ok(),
                    role: match *role {
                        options::ROLE_SIDEBAR => Some(Role::Sidebar),
                        options::ROLE_SLOT | options::ROLE_SLOT_OLD => Some(Role::Slot),
                        _ => None,
                    },
                    seen: seen.parse().unwrap_or(0),
                    ui: *ui == "1",
                    workmux_sidebar: *workmux_role == "sidebar",
                    sandbox: (!sandbox.is_empty()).then(|| sandbox.to_string()),
                    title: title.to_string(),
                });
            }
            ["C", name, tty, session_id, activity] => snapshot.clients.push(Client {
                name: name.to_string(),
                tty: tty.to_string(),
                session_id: session_id.to_string(),
                activity: activity.parse().unwrap_or(0),
            }),
            ["O", optout] => {
                snapshot.workmux_optout = optout.split_whitespace().map(String::from).collect();
            }
            _ => {}
        }
    }
    snapshot
}

/// Read the state of the tmux server with one invocation.
pub fn snapshot(tmux: &dyn Tmux) -> Result<Snapshot, TmuxError> {
    let out = run(
        tmux,
        &[
            TmuxCmd::new(["list-panes", "-a", "-F", &pane_format()]),
            TmuxCmd::new(["list-clients", "-F", &client_format()]),
            TmuxCmd::new([
                "display-message",
                "-p",
                &format!("O{SEP}#{{{}}}", options::WORKMUX_OPTOUT),
            ]),
        ],
    )?;
    Ok(parse(&out))
}

/// Builders for tests of the pure planners.
#[cfg(test)]
pub mod fixture {
    use super::*;

    pub fn pane(id: &str, session: &str, window: &str) -> Pane {
        Pane {
            session_id: session.to_string(),
            other_sessions: Vec::new(),
            session_name: format!("name-{session}"),
            session_path: String::new(),
            window_id: window.to_string(),
            window_name: "w".to_string(),
            window_width: 200,
            window_height: 50,
            window_manual: false,
            id: id.to_string(),
            tty: format!("/dev/pts/{id}"),
            width: 80,
            height: 50,
            dead: false,
            active: false,
            agent: None,
            role: None,
            seen: 0,
            ui: false,
            workmux_sidebar: false,
            sandbox: None,
            title: String::new(),
        }
    }

    pub fn sidebar(id: &str) -> Pane {
        Pane {
            role: Some(Role::Sidebar),
            ui: true,
            width: 32,
            window_name: "kmux".to_string(),
            ..pane(id, "$ui", "@ui")
        }
    }

    pub fn agent(id: &str, session: &str, agent: &str) -> Pane {
        Pane {
            agent: Some(AgentId::parse(agent).unwrap()),
            ..pane(id, session, &format!("@{session}"))
        }
    }

    /// The slot pane, in the UI window.
    pub fn slot(id: &str) -> Pane {
        in_ui(Pane {
            role: Some(Role::Slot),
            ..pane(id, "$ui", "@ui")
        })
    }

    /// Move a pane into the UI window.
    pub fn in_ui(mut pane: Pane) -> Pane {
        pane.session_id = "$ui".to_string();
        pane.window_id = "@ui".to_string();
        pane.window_name = "kmux".to_string();
        pane.ui = true;
        pane
    }

    /// A terminal of the user on a session.
    pub fn client(session: &str) -> Client {
        Client {
            name: format!("/dev/pts/c{session}"),
            tty: format!("/dev/pts/c{session}"),
            session_id: session.to_string(),
            activity: 0,
        }
    }

    /// The slot pane in the home session `session`: the agent of that
    /// session is on view.
    pub fn stand_in(id: &str, session: &str) -> Pane {
        Pane {
            role: Some(Role::Slot),
            ..pane(id, session, &format!("@{session}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_panes_and_clients() {
        let s = SEP;
        let out = format!(
            "P{s}$1{s}kmux{s}/home/u{s}@1{s}kmux{s}200{s}50{s}latest{s}%1{s}/dev/pts/1{s}32{s}50{s}0{s}1{s}{s}sidebar{s}{s}1{s}{s}{s}host\n\
             P{s}$1{s}kmux{s}/home/u{s}@1{s}kmux{s}200{s}50{s}latest{s}%5{s}/dev/pts/5{s}167{s}50{s}0{s}0{s}claude:/home/u/app{s}{s}17{s}1{s}{s}srt{s}fix{s}login\n\
             P{s}$2{s}app{s}/home/u{s}@2{s}w{s}167{s}50{s}manual{s}%2{s}/dev/pts/2{s}167{s}50{s}0{s}1{s}{s}slot{s}{s}{s}{s}{s}host\n\
             C{s}/dev/pts/3{s}/dev/pts/3{s}$1{s}1766400000\n\
             C{s}/dev/pts/4{s}/dev/pts/4{s}$2{s}1766400000\n\
             O{s}$3 $9\n\
             garbage\n"
        );
        let snap = parse(&out);
        assert_eq!(snap.panes.len(), 3);
        assert_eq!(snap.clients.len(), 2);
        let ui = snap.ui().unwrap();
        assert_eq!(ui.sidebar.unwrap().id, "%1");
        // The agent pane is in the UI window: it is on view. The slot pane
        // has its place in the home session.
        let on_view = snap.on_view().unwrap();
        assert_eq!(on_view.id, "%5");
        assert_eq!(on_view.seen, 17);
        assert_eq!(on_view.sandbox.as_deref(), Some("srt"));
        assert_eq!(on_view.height, 50);
        assert_eq!(on_view.title, format!("fix{s}login"));
        assert_eq!(
            on_view.kind_dir().unwrap(),
            (Kind::Claude, PathBuf::from("/home/u/app"))
        );
        let stand_in = snap.stand_in().unwrap();
        assert_eq!(stand_in.id, "%2");
        assert!(stand_in.window_manual);
        assert_eq!(snap.home_session(on_view), "$2");
        assert_eq!(snap.external_clients("$2"), 1);
        assert_eq!(snap.session_clients("$1"), 1);
        assert_eq!(snap.workmux_optout, ["$3", "$9"]);
        assert!(snap.slot_client().is_none());

        // With a terminal of `kmux slot`, its client gives the agent on view.
        let snap = Snapshot {
            slot_tty: Some("/dev/pts/4".to_string()),
            ..snap
        };
        assert_eq!(snap.slot_client().unwrap().name, "/dev/pts/4");
        assert_eq!(snap.external_clients("$2"), 0);
        assert!(snap.on_view().is_none());
    }

    #[test]
    fn a_pane_in_two_sessions_has_one_row() {
        let s = SEP;
        let row = |session: &str, id: &str, role: &str| {
            format!(
                "P{s}{session}{s}n{s}/{s}@1{s}kmux{s}200{s}50{s}latest{s}{id}{s}{s}32{s}50{s}0{s}1{s}{s}{role}{s}{s}1{s}{s}{s}host\n"
            )
        };
        let snap = parse(
            &[
                row("$1", "%1", "sidebar"),
                row("$1", "%2", "slot"),
                row("$9", "%1", "sidebar"),
                row("$9", "%2", "slot"),
                format!("C{s}a{s}a{s}$9{s}0\n"),
            ]
            .concat(),
        );
        assert_eq!(snap.panes.len(), 2);
        assert_eq!(snap.ui().unwrap().slot().unwrap().id, "%2");
        assert_eq!(snap.session_clients("$1"), 1);
        assert_eq!(snap.external_clients("$1"), 1);
    }
}
