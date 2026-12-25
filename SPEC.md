# kmux specification

kmux shows AI coding agents in tmux. One window has two panes: a sidebar that
lists the running agents, and one slot that shows one agent. A daemon keeps the
sidebar current from events, not from a poll.

kmux replaces old kmux (Go). It is written in Rust so that workmux features can
be moved into it with small changes.

## 1. Goals

1. A sidebar pane lists the running agents, with a tile for each agent as in the
   workmux sidebar.
2. A daemon gets events from tmux hooks and agent hooks, and sends snapshots to
   the sidebar. There is no poll loop in the sidebar.
3. One sidebar, one agent pane. No grid, no columns, no filler pane.
4. Rust, with the same main crates as workmux.

## 2. Not in version 1

- A sidebar in each window or session (the workmux global mode).
- A grid, a zoom mode, view panes.
- A Projects panel, a worktree tree, git status of projects.
- Worktree commands (`add`, `merge`, `remove`). worktrunk (`wt`) does these.
- Backends other than tmux.
- Status from pane text (the old kmux YAML rules).
- Idle timeout, custom commands, the old `kmux-run`.

Section 12 shows where each of these goes if it is added later.

## 3. Terms

| Term | Meaning |
|---|---|
| Agent | One agent CLI process in one tmux pane. Identity: kind + directory. |
| Kind | `claude`, `opencode` or `pi`. |
| Home session | The tmux session that an agent is made in. Each agent has one. The agent pane is there while the agent is not on view. |
| UI session | The tmux session `kmux`. It has one window: the UI window. |
| Sidebar | The left pane of the UI window. It runs `kmux _sidebar`. |
| Slot | The right position of the UI window. It has the pane of the agent on view, or the slot pane. With `kmux slot` (section 4.7), the slot is a terminal and no pane. |
| Slot pane | The one pane that runs the placeholder. It is in the slot when no agent is on view. If not, it has the place of the agent on view in its home session (the stand-in). |
| Placeholder | The text in the slot pane. It is the program `kmux _placeholder`. When no agent exists, it shows the picker (section 8.4) and not the text. |
| On view | The agent whose pane is in the slot. |

## 4. tmux model

### 4.1 Layout

```
UI session "kmux", one window
+-----------+--------------------------------+
| sidebar   | slot: the pane of the agent    |
| (fixed    | on view, or the slot pane      |
|  width)   |                                |
+-----------+--------------------------------+

Home sessions: one for each agent
  [CC]~/git/app               -> the slot pane (the agent is on view)
  [PI]~/git/app@feat          -> the agent pane
```

The agent on view has one tmux layer: its pane is a usual pane of the UI
window. kmux adds no pane to a home session but the slot pane, and sets no
option on it but the options of 4.5 and the window size of 4.3.

### 4.2 Invariants

The daemon makes these true after each pass:

1. The UI window has exactly two panes: the sidebar, and in the slot the
   slot pane or one agent pane. With a slot terminal (section 4.7): the
   sidebar only, and no slot pane exists.
2. An agent pane that is not on view is in its home session.
3. Exactly one slot pane exists. It is in the slot, or in the home session
   of the agent on view.
4. All identity is in tmux user options.

### 4.3 Show an agent

`swap-pane -d` exchanges two panes between windows. `S` is the slot pane.
Each operation is one tmux invocation:

| Case | Commands |
|---|---|
| The slot has `S`, show `B` | `swap-pane -d -s B -t S` |
| The slot has `A`, show `B` | `swap-pane -d -s B -t A ; swap-pane -d -s A -t S` |
| The slot has `A`, show nothing | `swap-pane -d -s S -t A` |

In the second case `B` goes into the slot first, thus the UI window never
shows the placeholder between two agents.

A program draws again when its pane changes size. Thus the daemon gives each
home window that has no client the size of the slot (`resize-window`). An
agent pane then has the same size at home and in the slot. A home window
that has a client follows that client (`set-option -w -u window-size`).

Session names do not change. No `rename-session`, no dummy session.

### 4.4 Repair

The same pass repairs the window after an event:

| Found | Action |
|---|---|
| The agent on view stopped | Its pane is gone from the slot, and the slot pane keeps the home session. Kill the slot pane, `split-window` a new one in the slot. The daemon then shows the first agent of the list. |
| The slot is empty | `split-window` a new slot pane to the right of the sidebar. |
| An agent is on view and no slot pane exists | `new-session -d` with the slot pane: a new home for that agent. |
| A second slot pane exists | Kill it. |
| The sidebar width is wrong | `resize-pane -x <columns>` on the sidebar. The columns are `sidebar.width` percent of the window, from `sidebar.min_width` to `sidebar.max_width`. |
| A home session has more panes or windows | Leave it. It belongs to the user. |
| The sidebar pane is gone | Respawn it. |
| No UI window exists | Kill the slot pane. |

If the UI window is killed while an agent is on view, that agent stops with
it.

### 4.5 Options

| Option | Scope | Value |
|---|---|---|
| `@kmux_agent` | pane | Agent id (section 5.1) |
| `@kmux_kind` | pane | Kind |
| `@kmux_dir` | pane | Agent directory, absolute |
| `@kmux_role` | pane | `sidebar` or `slot` (`placeholder` from an old kmux is read as `slot`) |
| `@kmux_sandbox` | pane | The sandbox of the agent, for example `srt`. Absent: no sandbox |
| `@kmux_seen` | pane | Unix time when the user last had this agent on view |
| `@kmux_ui` | window | `1` on the UI window |
| `@kmux_home` | session | `1` on a home session, also after its agent stopped (section 5.1.1) |

### 4.6 Rules for tmux use

- Only the module `tmux` starts the `tmux` program. Only the slice `kitty`
  starts the `kitty` program.
- Target a pane by pane id (`%12`) and a session by session id (`$3`). Do not
  target by name.
- Only the daemon changes the UI window and moves an agent pane. A CLI command
  sends a request to the daemon.
- Each pass reads one snapshot (`list-panes -a` + `list-clients`), makes a plan
  with a pure function, and applies the plan as one command chain.
- tmux 3.3 or later.

### 4.7 Slot in a terminal

`kmux slot` makes the slot a terminal of its own, for example the right
split of two kitty windows. The left split runs `kmux`. Each agent pane
then stays in its home session, and a second terminal on a home session
shows the agent also while it is on view.

- `kmux slot` sends `slot {tty}` to the daemon and keeps the connection. The
  slot terminal is registered while that connection is open. The daemon
  keeps nothing else: a new daemon gets the registration again.
- While a slot terminal is registered, the client of the slot is the tmux
  client whose terminal is `tty`, and the agent on view is the agent of the
  session that this client shows. The daemon sends an agent pane in the UI
  window home, kills the slot pane, and does not set the sidebar width or
  the size of a home window.
- Show `B` while the terminal has a client: `switch-client -c <client> -t
  <pane of B>`. The terminal keeps its one client, thus a change of
  agent starts no process.
- Show `B` while the terminal has no client: the daemon sends `attach
  {session}` with the pane id of `B` (`%12`), and `kmux slot` runs `tmux
  attach-session -t <pane of B>`. The pass waits for the client (1 s
  at most) before it reads the next snapshot. The target is the pane and not
  the session, because the home session can have a different current window.
- Show nothing: `detach-client` on that client.
- With no client, `kmux slot` shows the placeholder text. `q` stops it.
  When no agent exists, or the snapshot has `picker`, it shows the picker
  (section 8.4) and `Ctrl+c` stops it.
- When the connection closes, the daemon makes the slot pane again and puts
  the agent that was on view into the slot.
- At registration, the terminal shows the agent that was on view, or the
  first agent of the list.
- `Enter` in the sidebar gives the focus to the slot terminal with
  `kitty @ focus-window`, if `kmux slot` has `KITTY_LISTEN_ON` and
  `KITTY_WINDOW_ID`. In other terminals the focus does not change.
- `layout: kitty` in the config makes `kmux` do this layout: it starts
  `kmux slot` in a split to the right with `kitty @ launch
  --location=vsplit`, then opens the UI. If a slot terminal is registered
  already, it makes no second split. kitty needs `allow_remote_control`
  and the `splits` layout. A terminal that is not a kitty window gets the
  tmux layout.

## 5. Agents

### 5.1 Identity and names

- Agent id: `<kind>:<canonical absolute directory>`.
- One agent for each id. A second launch shows the agent that runs.
- Home session name: the syntax of `~/.local/bin/agents`,
  `<marker><main worktree with ~>[@<worktree>]`, for example `[CC]~/git/app@feat`.
  The marker is `[CC]`, `[OC]` or `[PI]`. A directory in no git repository gives
  `<marker>[∅]<dir>`, but `~`, and `~/.config` with its subfolders, give
  `<marker>[dotfiles]<dir>`. tmux replaces `.` and `:` in a session name, thus
  the name has them as `_`. The name is for people only.

### 5.1.1 Adopted agents

An agent that `~/.local/bin/agents` started has a session with the same name
syntax, but no kmux pane options and no kmux environment. The daemon adopts
it in each pass, in the invocation of the pass:

- The session name starts with a marker (`[CC]`, `[OC]`, `[PI]`), and the
  session has no agent pane and no `@kmux_home`.
- The daemon sets `@kmux_home 1` on each session that it adopts, and `kmux
  new` sets it on each session that it makes. Thus a shell that the user
  opened in a home session does not become an agent when the agent stops.
- The first pane that is not a workmux sidebar becomes the agent. The directory
  is the start directory of the session (`#{session_path}`).
- `[*]` after the marker (`[CC][*]~/git/app`) is the mark of a sandboxed
  agent: its pane gets `@kmux_sandbox srt`.
- One agent for each id: the sandboxed agent (`[CC][*]`) or the bare agent
  of a directory that has an agent already is not adopted.
- `kmux new` adopts before it looks for the agent, so it starts no second one.
- `agents` sets the three pane options itself (the daemon then sets
  `@kmux_home`), then runs
  `kmux show --ui --focus <id>` and gives the focus to the terminal of the
  UI session. It opens that terminal (`kmux`) if there is none.

Status: the hook of an adopted agent has only `TMUX` and `TMUX_PANE`. The daemon keeps
`<status dir>/panes/<pane number>` with the agent id for each agent pane.
`<status dir>` is the directory of the tmux server (section 7.2).
`kmux status` without `KMUX_AGENT` finds that directory from the socket path in
`$TMUX` (it does not use the socket), reads that file and writes the usual
status file. Without the file it does nothing.

### 5.2 Launch

`kmux new <kind> [dir]`:

1. Find the directory (default: the current directory; a subdirectory resolves
   to its worktree root).
2. If the agent runs, ask the daemon to show it. Stop.
3. `new-session -d` with the agent command, and set the pane options.
4. Ask the daemon to show it.

The agent command comes from the config (section 9). It gets these environment
variables: `KMUX_AGENT` (the id), `KMUX_STATUS_DIR` (section 7.2). A sandbox
wrapper such as `srt` is part of the configured command; kmux has no sandbox
code.

### 5.3 Stop

`x` in the sidebar kills the agent pane. It asks first only when the status
is `working` or `waiting`: an agent that is `done` or `paused` or has no status stops
at once. Repair (section 4.4) does the rest.

### 5.3.1 Restart

`r` in the sidebar starts the agent again. It asks first by the same rule as
`x`. The daemon runs `respawn-pane -k` on the agent pane with no command:
tmux stops the process and starts the command of the pane again, in its
start directory. The pane stays, thus the agent keeps its id, its options
and its place (the slot or its home session). The command gets `KMUX_AGENT`
and `KMUX_STATUS_DIR` again, because the pane of the agent on view is not in
its home session. The daemon then writes the status `clear` for the agent:
the new process has no status.

The command is the command that the pane started with. A change of the
config applies only to a new agent. The agent continues its conversation
because its command does this: each default command of section 9 is
`<cli> --continue || <cli>`. kmux adds no argument, because the agent CLI can
be in a wrapper (a sandbox).

### 5.4 Attach from a different terminal

A pane is in one window only. Thus a terminal on the home session of the
agent on view shows the slot pane, with a text that tells where the agent
is. A terminal on a different home session shows its agent.

- `kmux attach <kind> [dir]` attaches the terminal to the home session. If
  the agent is on view, it first asks the daemon to send the agent home
  (`hide {agent}`), thus the terminal gets the agent.
- A tmux client that attaches or switches to a home session (with no kmux
  command) does not change the slot.
- The sidebar shows a mark on an agent whose home session has a client.
- With a slot terminal (section 4.7), a terminal on a home session always
  shows the agent.

## 6. Daemon

### 6.1 Lifecycle

- One daemon for each tmux server. The instance id is a hash of the tmux socket
  path.
- These start it if it does not run: `kmux`, `kmux new`, `kmux show`,
  `kmux popup`, `kmux slot`, and the picker when it shows, starts or stops an
  agent. `kmux attach` starts it only if the agent is in the UI window. A file
  lock (`flock`) prevents two daemons.
- It runs detached, with no terminal, and logs to
  `$XDG_STATE_HOME/kmux/daemon.log`.
- It stops when the tmux server is gone, or when no agent and no UI session
  exist for 30 seconds. It removes its hooks and its socket when it stops.
- It keeps no private state. Everything comes from tmux options and status
  files, so a restart is safe at any time.

### 6.2 Event sources

| Source | Mechanism | Use |
|---|---|---|
| tmux | Global hooks at index `[90]` that run `run-shell -b "kmux _notify"` | Pane, session and client changes |
| Agent CLI | Agent hooks write a status file; the daemon watches the directory | Agent status |
| Sidebar and CLI | Requests on the unix socket | Show, hide, kill, restart, launch |
| Timer | One safety observation each 5 s while a sidebar is connected, each 30 s if not | Pane titles; events that tmux does not report |

tmux hooks: `pane-exited`, `after-kill-pane`, `session-created`,
`session-closed`, `client-attached`, `client-detached`,
`client-session-changed`, `window-resized`. The daemon installs them again
when the process id of the tmux server changes.

`kmux _notify` connects to the socket, writes one frame and exits. It never
starts the daemon and always exits with 0.

Events within 50 ms become one pass.

### 6.3 Main loop

One thread owns all tmux writes:

```
wait for: event | request | status file change | timer
  -> snapshot (one tmux call)
  -> merge status files
  -> plan (pure) -> apply (one tmux call)
  -> publish a snapshot if it changed
```

Worker threads (file watcher, socket accept) only send messages to this thread
(`std::sync::mpsc`). No async runtime.

### 6.4 Socket protocol

- Path: `$XDG_RUNTIME_DIR/kmux/<instance>.sock`, mode `0600`.
- Frame: 4-byte big-endian length, then JSON. Maximum 1 MiB. This is the
  workmux framing.
- Each message has `"v": 6`. A daemon with a different version answers with
  `error` and `"restart": true`. The `v` of this answer is the version of the
  daemon, and the old side starts again:
  - The daemon is older: the client stops it and starts the installed one.
    `kmux` does this before it selects the agent to show.
  - The client is older: a sidebar, a placeholder or `kmux slot` replaces
    itself with the installed program (`exec`), one time for each daemon
    version. If the versions are different after that, it shows a message.
    Each other command restarts the daemon one time.

Client to daemon:

| Message | Effect |
|---|---|
| `subscribe` | The daemon sends a snapshot now and after each change |
| `show {agent}` / `show {next}` / `show {prev}` | Put the agent in the slot |
| `hide` | Show no agent in the slot |
| `kill {agent}` | Stop the agent |
| `restart {agent}` | Start the agent again in its pane (section 5.3.1) |
| `picker` / `picker {close}` | Show the picker in the slot / remove it and put the agent back (section 8.4) |
| `slot {tty, kitty?}` | This connection is the slot terminal (section 4.7). The daemon sends snapshots and `attach` |
| `notify` | A tmux event occurred |
| `shutdown` | Stop the daemon |

Daemon to client: `snapshot`, and `ok` or `error {message}` for a request.
To the slot terminal also `attach {session}`: the pane id of the agent.

Snapshot:

```json
{
  "v": 6,
  "rev": 42,
  "on_view": "claude:/home/u/git/app",
  "warnings": [],
  "agents": [{
    "id": "claude:/home/u/git/app",
    "kind": "claude",
    "dir": "/home/u/git/app",
    "project": "app",
    "worktree": null,
    "pane": "%12",
    "title": "fix login",
    "status": "waiting",
    "status_ts": 1766400000,
    "seen": true,
    "external_clients": 0,
    "sandbox": "srt",
    "git": {
      "ahead": 0, "behind": 0, "is_dirty": true,
      "lines_added": 12, "lines_removed": 3,
      "uncommitted_added": 5, "uncommitted_removed": 0,
      "base_branch": "main", "branch": "feat",
      "has_upstream": false, "is_rebasing": false
    }
  }],
  "picker": false,
  "slot_terminal": false
}
```

`picker`: the slot must show the picker (section 8.4). `slot_terminal`: a
slot terminal is registered (section 4.7).

`git` has the workmux `GitStatus` fields, but not `has_conflict`. It is absent
when the directory is not a git worktree. A worker thread collects it each 5 s
while a sidebar is connected, and at once after a status file change. A new
result makes a new snapshot with no tmux call.

## 7. Status

### 7.1 States

| State | Meaning | Source |
|---|---|---|
| `working` | The agent processes | Agent hook |
| `waiting` | The agent needs an answer | Agent hook |
| `done` | The agent completed its turn | Agent hook |
| `paused` | The user interrupted the turn | Agent hook |
| none | No report yet | — |

A `done` or `waiting` state is "seen" when `@kmux_seen` is later than
`status_ts`. The daemon sets `@kmux_seen` when the agent is on view and the
UI session has a client.

### 7.2 Transport: status files

An agent can run in a sandbox that blocks unix sockets. Thus the agent hook
does not use the daemon socket or tmux. It writes a file:

- Command: `kmux status <working|waiting|done|paused|clear>`.
- It reads `KMUX_AGENT` and `KMUX_STATUS_DIR`. If one of them is not set, it
  uses the pane file of an adopted agent (section 5.1.1). Without that file it
  does nothing and exits with 0.
- It writes `<dir>/<sha256 of the id>.json` with a temporary file and a rename:
  `{"agent": "...", "status": "working", "ts": 1766400000}`.
- Each tmux server has its own directory: `<status_dir>/<instance>`, mode
  `0700`. `<instance>` is the instance id of the daemon (section 6.1). Thus a
  daemon does not delete the files of the agents of a different server.
  `KMUX_STATUS_DIR` is this directory.
- The default `status_dir` is `/tmp/kmux-<uid>/status`. The config can change
  it. The sandbox must permit writes to it.

The daemon watches the directory (`notify` crate), reads a changed file, and
rejects a file that does not parse. It deletes the file of an agent that is
gone. The files are data only; nothing in them is run.

### 7.3 Hook setup

`kmux setup` installs the hooks for each agent CLI that it finds, and
`kmux setup --check` reports the state. Port `src/agent_setup/` from workmux
(MIT) for `claude`, `opencode` and `pi`. The hook events come from
workmux:

| Agent event | Command |
|---|---|
| Prompt submitted, tool used | `kmux status working` |
| Claude Code: `PermissionRequest`, `PreToolUse` of `AskUserQuestion` or `ExitPlanMode`, `Notification` of `permission_prompt` or `elicitation_dialog` | `kmux status waiting` |
| opencode: `permission.asked`, `question.asked` | `kmux status waiting` |
| opencode: `permission.replied`, `question.replied`, `question.rejected` | `kmux status working` |
| Stop | `kmux status done` |
| Interrupt (Claude Code 2.1.335 or later), pi: a turn that was aborted | `kmux status paused` |

`pi` has no `waiting` event. opencode has no interrupt event.

The subagent events of Claude Code have no hook, as they have in workmux.
Claude Code makes its recap some minutes after a turn ends, and that ran a
subagent hook: `done` became `working` again. `kmux setup` removes a kmux
command that is not in this table.

## 8. Sidebar

A `ratatui` + `crossterm` program. It connects to the daemon, subscribes, and
draws each snapshot. It makes no tmux calls and reads no files but its config.
If the connection drops, it tries again with backoff and shows `no daemon`.

### 8.1 Tile

Three lines and a divider for each agent, and one divider above the first
agent: the workmux `tiles` layout, in
the gruvbox material dark colours (medium contrast). The sidebar has
the background `#141617`, the selected tile `#1d2021`.

```
█       feat                12:05
█  ⣤⣸⠇  claude        +12 -3 * +5
█  ⠈⠋⠀  fix login             [T]
────────────────────────────────
```

The icon has the three lines of the tile and 3 columns. It is braille dots,
with lines two dots thick:

```
done   waiting   paused   none   working (first frames; two arcs turn about the centre)
⠀⠀⣤    ⣠⠤⣄       ⣠⠀⣄      ⣠⣤⣄    ⢠⣤⡄  ⠀⣤⣄  ⠀⢠⣄  ⠀⠀⣄  ⠀⠀⣀  ⠀⠀⠀   10 frames
⣤⣸⠇    ⠀⠴⠋       ⣿⠀⣿      ⣿⠀⣿    ⠀⠀⠀  ⠀⠀⠀  ⣀⠀⠉  ⣤⠀⠛  ⣶⠀⠿  ⣿⠀⣿
⠈⠋⠀    ⠀⠛⠀       ⠙⠀⠋      ⠙⠛⠋    ⠘⠛⠃  ⠙⠛⠀  ⠙⠃⠀  ⠙⠀⠀  ⠉⠀⠀  ⠀⠀⠀
```

An agent that has no status (`none`) has the ring that the `working` frames
turn on, in grey and with no animation.

One `working` frame takes 100 ms. The frames are in `src/features/sidebar/ui.rs`.

| Part | Content |
|---|---|
| Background | `#141617`. The selected tile: `#1d2021`. |
| Stripe | A full block (`█`), then two spaces. Colour by state, also on the selected tile. |
| Icon | By state, as shown. `working` blue `#7daea3`, `waiting` red `#ea6962`, `done` green `#a9b665`, `paused` purple `#d3869b`, none: grey `#928374`. Dim when seen. |
| Line 1 | Worktree name, or project name. Bold for the agent on view, yellow on the selected tile. Right: time since the last status change (`m:ss`, `Nh`, `Nd`). |
| Line 2 | Kind, then ` · ` and the sandbox if the agent has one (`claude · srt`). The worktree name on line 1 contains the project name. Right: git diff statistics. |
| Line 3 | Pane title. Right: `[T]` when a terminal shows the home session of the agent. |

Git diff statistics: `R` while a rebase is in progress, then the committed
lines against the base branch (dim), then `*` and the lines that are not
committed. On a narrow line the committed part goes first, then the part that is
not committed.

Order: `waiting`, then `done` not seen, then `working`, then the others. In a
group, the most recent change is first. The order does not change while the
cursor moved in the last 2 seconds.

The `waiting` icon hops: two dots up and down again in 4 frames, then a rest
of 8 frames. The `done` icon hops in the same way for 10 seconds after the
status change. An icon does not hop when the agent is seen.

The agent on view is seen at once. When it gets the `done` or `waiting`
status while it is on view, its icon hops 3 times, then it is still. It also
stops when a different agent comes on view.

The spinner timer runs only while an agent is `working` or its icon hops.

### 8.2 Keys

| Key | Action |
|---|---|
| `j` / `k`, arrows | Move |
| `Home` / `End` | First / last |
| `Enter`, `l` | Show the agent and focus the slot |
| `a` | The agent picker (section 8.4) in the slot |
| `r` | Restart the agent (section 5.3.1; asks first if it is `working` or `waiting`) |
| `x` | Kill the agent (asks first if it is `working` or `waiting`) |
| a key of `sidebar.keys` | Run its command in `sh`, in the directory of the selected agent (also in `KMUX_DIR`; the pane id of the agent is in `KMUX_PANE`). The key replaces a built-in key. A command that fails gives a message. |
| `?` | Help |

A mouse click on a tile is the same as `Enter`.

The row below the last tile has the text `? -> keybinds`, at the
center: the key in yellow, the text in grey (`#928374`). `?` puts the list
of the keys in the place of this row, in the same colors, at the left after
one column of space, with the arrows in one column.
The next key removes it.
`sidebar.align` gives the vertical position of the list, with
these rows: `top`, `middle` (the default) or `bottom`.

When the sidebar gets or loses the focus, the cursor goes to the agent on view. The
sidebar reads the focus events of the terminal, thus the daemon sets the
tmux server option `focus-events on`.

### 8.3 Window name

The daemon sets the name of the UI window to `kmux`, or `kmux [N!]` when
`N` agents wait and are not seen.

### 8.4 Picker

One list with a filter: `~`, `~/.config`, then the directories of
`project_roots`. A directory that has an agent shows the agent in its row:
the path, then the age, the kind and the title. The agents of other
directories are first. A query that is a path (`/x`, `~/x`) adds that
directory. A directory of `project_roots` shows its name, not its path.
A directory of the list that is a linked worktree (its `.git` file) is
after its main worktree, if the list has the main worktree. Its row shows
an indent of two columns, a yellow guide (`| `, or `╰ ` for the last one)
and its branch (from the `HEAD` file of its git
directory), or its directory name if it has no branch. The filter reads
the path, and for these rows also the branch. The picker requests extended keys (modifyOtherKeys, kitty
protocol) for `Ctrl+Enter`. No preview, no fzf, no workmux.

The picker is in the slot, in the two layouts: in the slot pane, or in the
terminal of `kmux slot`. It draws a box with a border at the center (70 %
of the slot) and the color `#141617` outside the box. `kmux pick` draws no
box.

`a` in the sidebar and `kmux popup` send `picker` to the daemon. The daemon
shows no agent in the slot, sets `picker` in the snapshot, and gives the
focus to the slot. `Esc` sends `picker {close}`: the daemon puts back the
agent that was on view, and selects the sidebar pane again if it was the
active pane. A `show` request also ends the picker.

When no agent exists (at the start, or after the last agent stops), the
slot shows the picker and gets the focus: the slot pane selects itself, a
slot terminal in kitty gets the focus of kitty. This picker stays until an
agent exists: `Esc` only clears the filter.

| Key | Action |
|---|---|
| `Enter` | Agent: show it and focus the slot. Project: start `claude` bare there |
| `Ctrl+Enter`, `Ctrl+s` | Start `claude` in the directory of the row with its `sandbox_command`. No `sandbox_command`: an error |
| `Tab` | Select the kind for the directory of the row. `Enter` or `1`-`3` start it bare, `Ctrl+Enter` or `Ctrl+s` starts it sandboxed |
| `Ctrl+o` | Project: start the agent, do not show it, keep the picker |
| `Ctrl+n` | New worktree: ask for a name in a small box (50 x 4) that floats at the center of the list. `Enter` runs `wt --yes switch --no-cd --format json [--create] <name>` (worktrunk) in the main worktree of the row; `--create` if the branch does not exist. Start an agent in the `path` of the answer. While `wt` runs, the box shows its command. `Backspace` in an empty box goes back to the list |
| `Ctrl+d` | Delete worktree: only for a row whose directory is a linked worktree. Ask in a small box (60 columns) that floats at the center of the list: `y` deletes, a different key goes back. `y` runs `wt --yes remove --foreground <directory>` (worktrunk) in the main worktree; `wt` also deletes the branch if it adds no changes to the default branch. Then stop the agents of the directory and read the list again. If `wt` refuses (changes that are not committed), the box shows its message and asks again: `y` runs the command with `--force`. While `wt` runs, the box shows `wt remove ...` |
| `Ctrl+x` | Stop the agent (no confirmation) |
| arrows, `Ctrl+j` / `Ctrl+k`, `Ctrl+p` (up) | Move |
| `Esc` | Cancel |

## 9. CLI and config

```
kmux                       Open the UI: start the daemon, make the UI session
                             if necessary, then attach or switch-client to it
kmux slot                  Be the slot in this terminal (section 4.7)
kmux new <kind> [dir]      Start an agent, or show it if it runs.
                             `--sandbox`: with the `sandbox_command`
kmux pick                  The picker (section 8.4) in this terminal. Exit
                             status 1 if it showed no agent
kmux popup                 The picker in the slot (section 8.4)
kmux attach <kind> [dir]   Attach this terminal to the home session
kmux show <id|next|prev>   For tmux key bindings and `~/.local/bin/agents`.
                             `--focus`: the agent pane becomes the active
                             pane. `--ui`: make the UI session first
kmux ls [--json]           List the agents
kmux pane <kind> [dir]     Print the pane id of the agent
kmux status <state>        For agent hooks
kmux setup [--check]       Install the agent hooks
kmux daemon stop           Stop the daemon
kmux daemon restart        Stop the daemon and start the installed one, if a
                           daemon runs. `install.sh` uses it.
kmux _sidebar | _daemon | _notify     Internal
```

`~/.config/kmux/config.yaml`; each key has a default in the binary:

```yaml
layout: tmux           # tmux: the slot is a tmux pane. kitty: a kitty split
sidebar:
  width: 56            # columns
  align: middle        # the list: top, middle or bottom
  keys: {}             # key: shell command, for the selected agent
                       #   g: lazygit-in-a-window "$PWD"
                       # or with a label for the list of the keys:
                       #   g: {command: 'lazygit-in-a-window "$PWD"', label: git}
status_dir: /tmp/kmux-$UID/status   # one subdirectory for each tmux server
project_roots:         # for the picker
  - ~/git
sandbox_name: srt      # the name on the tile of a sandboxed agent
agents:
  claude:
    command: "claude --continue || claude"   # the bare agent
    sandbox_command: "..."                   # optional: the sandboxed agent
  opencode:
    command: "opencode --continue || opencode"
  pi:
    command: "pi --continue || pi"
```

A user who uses `srt` puts it in `sandbox_command`. An agent that starts
with that command has `[*]` in its session name and the pane option
`@kmux_sandbox <sandbox_name>`.

## 10. Code structure

One crate. The code is in vertical slices: each feature has its CLI command,
its daemon handler, its types and its tests in one directory.

```
kmux/
├── Cargo.toml
├── SPEC.md
├── src/
│   ├── main.rs              # parse arguments, call one slice
│   ├── cli.rs               # clap definitions only
│   ├── config.rs
│   ├── domain.rs            # AgentId, Kind, Status, Agent
│   ├── tmux/                # shared: the only code that runs tmux
│   │   ├── mod.rs           # trait Tmux, struct RealTmux
│   │   ├── command.rs       # TmuxCmd, chain
│   │   ├── snapshot.rs      # list-panes + list-clients -> Snapshot
│   │   └── options.rs       # option names
│   ├── proto/               # shared: wire types and framing
│   │   ├── mod.rs
│   │   └── frame.rs
│   └── features/
│       ├── daemon/          # run loop, scheduler, socket server, start/stop, tmux hooks
│       ├── agents/          # new, ls, pane, kill, naming
│       ├── slot/            # plan.rs (pure), apply.rs, repair, terminal.rs (`kmux slot`)
│       ├── kitty/           # the kitty layout, focus of a kitty window
│       ├── status/          # `status` command, inbox watcher, setup/{claude,opencode,pi}.rs
│       ├── sidebar/         # app.rs, ui.rs, client.rs, keymap.rs
│       ├── git/             # git status of a worktree, the worker thread
│       ├── attach/
│       └── open/            # `kmux` with no arguments: the UI session
└── tests/
    ├── common/mod.rs        # private tmux server (`tmux -L kmux-test-<pid>`)
    └── *.rs                 # one file for each slice
```

Dependency rules:

- A slice can use `domain`, `config`, `tmux` and `proto`.
- A slice does not use a different slice. The exceptions:
  - `daemon` calls the handler of each slice.
  - `slot` runs the picker (`agents::popup`) and uses `kitty`.
  - `agents` makes a worktree with the git command of `git` (deprecated).
  - `status` finds the agent of a pane with `agents::adopt`, which writes its
    files with `status::make_private_dir` and `status::write_atomic`.
- `tmux` and `proto` use only `domain`.

### 10.1 Practices

- Planners are pure: `fn plan(&Snapshot, &Want) -> Vec<TmuxCmd>`. Unit tests
  need no tmux.
- `trait Tmux` has a fake for tests. Integration tests use a real tmux server on
  a private socket and never the server of the user.
- `thiserror` for errors in `tmux`, `proto` and `domain`; `anyhow` in slices and
  `main`.
- `tracing` to a log file. No `println!` out of the CLI output code.
- `#![forbid(unsafe_code)]`. `cargo clippy -- -D warnings` and `cargo fmt
  --check` in CI.
- No `unwrap` or `expect` out of tests, but for a poisoned mutex.
- Threads and channels, no async runtime (same as workmux).
- Atomic writes (temporary file + rename) for each file that a different
  process reads.

### 10.2 Crates

`clap`, `serde`, `serde_json`, `serde_yaml`, `anyhow`, `thiserror`, `ratatui`,
`crossterm`, `signal-hook`, `notify`, `nix`, `sha2`, `home`, `tracing`,
`tracing-subscriber`, `tracing-appender`, `unicode-width`. Dev: `tempfile`.

These are a subset of the workmux dependencies, at the same versions.

## 11. Milestones

Each milestone is usable and has an acceptance test.

| # | Slices | Acceptance |
|---|---|---|
| 1 | `tmux`, `domain`, `agents` | `kmux new claude` makes a home session. `kmux ls` lists it. A second `new` makes no second agent. |
| 2 | `proto`, `daemon` | The daemon starts one time for two concurrent callers. A client with `subscribe` gets a new snapshot less than 200 ms after `kill-pane`. The hooks are gone after `daemon stop`. |
| 3 | `slot`, `open` | `kmux show` changes the slot in one tmux invocation. An agent pane does not change size when it comes into the slot. Each invariant of 4.2 holds after: the agent on view stops, the slot pane is killed, the window is resized. |
| 4 | `sidebar` | The sidebar lists agents, and `Enter` shows one. With no events, the sidebar starts no process for 5 seconds, and the daemon only its safety observation and git. |
| 5 | `status` | `kmux setup` installs the claude hooks. The tile shows `working`, `waiting` and `done`. The seen rule works. A status file from a sandbox arrives. |
| 6 | `attach`, window name, `a` picker, `x` | Section 5.4 and 8.3 behave as written. |

## 12. Later: where workmux and old kmux features go

| Feature | Source | New slice |
|---|---|---|
| Row templates (`{primary} {fill} {elapsed}`) | workmux `sidebar/template/` | `features/sidebar/template/` |
| PR and check status | workmux `sidebar/daemon/workers.rs`, `github` | `features/github/`, a daemon worker; new snapshot fields |
| Groups, fold, sort modes | workmux `sidebar/app.rs`, `snapshot.rs` | `features/sidebar/` |
| Worktree `add` / `merge` / `remove` | workmux `command/add.rs` and others | None: worktrunk (`wt`) does these. `agents/worktree.rs` calls `wt switch --create` (`Ctrl+n`) and `wt remove` (`Ctrl+d`) |
| More agent kinds | workmux `agent_setup/` | `features/status/setup/` |
| Quiet and interrupted detection | workmux `daemon/observe.rs` | `features/status/quiet.rs` |
| Status from pane text | old kmux `internal/status/detect` | `features/status/detect/` |
| Idle timeout | old kmux `internal/status/idle.go` | `features/agents/idle.rs` |
| Run a command outside the sandbox | old kmux `scripts/kmux-run` | Keep as a script |

Keep the snapshot field names equal to the workmux `AgentPane` names where a
field has the same meaning. This makes a port of the workmux UI code simpler.

## 13. Decisions

| Decision | Reason |
|---|---|
| `swap-pane` into the slot, not a nested tmux client | One tmux layer for the agent on view: the prefix key and the escape time apply one time, there is no second status line, and a change of agent starts no process. The cost: a pane is in one window only, thus a terminal on the home session of the agent on view shows the slot pane, not the agent. `kmux attach` sends the agent home first. A nested client (`tmux attach` in the slot pane) had the opposite trade. |
| `kmux slot`: the slot as a second terminal, as an option | One tmux layer, and each agent pane stays in its home session, thus a second terminal always shows the agent. A change of agent is `switch-client` on one client. The cost: kmux cannot make the layout in each terminal, thus `swap-pane` stays the default. |
| A dedicated UI session, not "the current window becomes the UI" | One known place. No code to restore a window of the user. |
| Status by files, not by socket | It works from a sandbox that blocks unix sockets. |
| tmux hooks + `_notify`, not tmux control mode | Same model as workmux. A control-mode client is counted as an attached client and changes `session_attached`. |
| A slow safety observation stays | tmux has no hook for a pane title change, and a hook can fail. |
| The daemon has no private state | A crash or an upgrade loses nothing. |
| One agent for each kind and directory | Same as old kmux. The id is stable for scripts. |
