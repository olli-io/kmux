# kmux

> [!WARNING]
> kmux is made for my own workflow. It is not intended to be general.

kmux shows parallel AI coding agents (claude, opencode, pi) in tmux. One window
has two parts: a sidebar that lists the running agents with their status, and
one pane that shows one agent. Each agent runs in a tmux session of its own and
continues to run when you detach from kmux.

![kmux screenshot](docs/screenshot.png)

## Prerequisites

- **tmux** 3.3 or newer
- **Rust** with `cargo` (to build)
- **git**, for the diff statistics in the sidebar and for new worktrees
- At least one agent CLI: `claude`, `opencode` or `pi`

## Install

From a checkout:

```sh
./install.sh
```

It builds from source with `cargo install`, which puts `kmux` in
`~/.cargo/bin`. Make sure that directory is on your `PATH`. If kmux runs, the
script starts its sidebar and slot pane again on the new build.

## Quick start

```sh
kmux setup         # install the status hooks of the agent CLIs
kmux new claude    # start claude in the current project
kmux               # open the UI
```

`kmux setup` is necessary one time. Restart the agents that ran before it.

If no agent runs, `kmux` shows the picker: select a project and press `Enter`
to start claude there.

There is no quit key. Detach from tmux to leave kmux; the agents continue to
run. Do not kill the `kmux` window: the agent in the slot stops with it.

## Layout

The tmux session `kmux` has one window: the sidebar on the left and the slot on
the right. The slot shows one agent, or the picker.

Each agent has a home session, for example `[CC]~/git/app` or
`[PI]~/git/app@feat` for a worktree. The markers are `[CC]` (claude), `[OC]`
(opencode) and `[PI]` (pi). When you show an agent, kmux moves its pane from the
home session into the slot. When you show a different agent, the pane goes back.

There is one agent for each kind and directory. In a git repository, the
directory is the root of the worktree, also if you start in a subdirectory.

kmux also adds a tmux session that it did not start to the list, if the session
name starts with one of the markers.

With kitty, the slot can be a kitty split. See
[layout: kitty](docs/configuration.md#layout-kitty).

## Commands

`<kind>` is `claude`, `opencode` or `pi`. `[dir]` is the current directory by
default.

| Command | Function |
| --- | --- |
| `kmux` | Open the UI. In tmux, switch to it. |
| `kmux new <kind> [dir]` | Start an agent, or show it if it runs. `--sandbox` starts it with the `sandbox_command` of the config. |
| `kmux pick` | Open the picker in this terminal. The exit status is 1 if it showed no agent. |
| `kmux popup` | Open the picker in the slot. |
| `kmux attach <kind> [dir]` | Attach this terminal to the home session of a running agent. If the agent is in the slot, it goes home first. |
| `kmux show <target>` | Put an agent in the slot. The target is `next`, `prev` or an agent id from `kmux ls`. `--focus` also selects the agent pane. `--ui` first makes the UI session if there is none. |
| `kmux slot` | Make this terminal the slot. See [layout: kitty](docs/configuration.md#layout-kitty). |
| `kmux ls` | List the agents: id, status, pane id and title. `--json` prints JSON. |
| `kmux pane <kind> [dir]` | Print the tmux pane id of a running agent. |
| `kmux status <state>` | Report a status: `working`, `waiting`, `done`, `paused` or `clear`. The agent hooks use it. |
| `kmux setup` | Install the agent hooks. `--check` only reports their state. |
| `kmux daemon stop` | Stop the background process. The agents continue to run. |
| `kmux daemon restart` | Stop the background process and start the installed one, if one runs. |

`kmux show` is useful in tmux key bindings:

```tmux
bind-key n run-shell "kmux show next"
```

To send text to an agent from a script, use its pane id:

```sh
tmux send-keys -t "$(kmux pane claude)" 'hello' Enter
```

## Sidebar keys

| Key | Function |
| --- | --- |
| `j` / `k`, `Down` / `Up` | Move the cursor |
| `Home` / `End` | Go to the first or last agent |
| `Enter`, `l` | Show the agent and focus the slot |
| `a` | Open the picker in the slot |
| `r` | Restart the agent in its pane, with the command that it started with. The default commands continue the conversation. If it is `working` or `waiting`, kmux asks first: `y` restarts it. |
| `x` | Stop the agent. If it is `working` or `waiting`, kmux asks first: `y` stops it. |
| `?` | Show the keys |

A click on an agent is the same as `Enter`. You can add keys that run your own
commands with [`sidebar.keys`](docs/configuration.md#sidebarkeys).

## Picker keys

The picker lists `~`, `~/.config`, the directories in `project_roots` and all
running agents. A project shows its directory name. A linked git worktree is
below its main worktree, with an indent, a guide and its git branch (`| feat`,
`╰ fix` for the last one).
Type to filter: the filter reads the path and the branch. You can also type the path of a directory
(`/path` or `~/path`).

| Key | Function |
| --- | --- |
| `Enter` | Show the agent. If the directory has no agent, start claude there without the sandbox. |
| `Ctrl+Enter`, `Ctrl+s` | Start claude in the sandbox |
| `Tab` | Select the agent kind for the directory. Then `Enter` or `1`-`3` starts it, `Ctrl+Enter` or `Ctrl+s` starts it in the sandbox, and `Backspace` goes back. |
| `Ctrl+o` | If the directory has no agent, start claude in the background and keep the picker open |
| `Ctrl+n` | Type a name in a small prompt, then make a git worktree with worktrunk and start claude in it |
| `Ctrl+d` | Delete the linked git worktree of the row with worktrunk (`wt remove`). kmux asks first. The agents in the worktree stop. |
| `Ctrl+x` | Stop the agent. kmux does not ask first. |
| `Down` / `Up`, `Ctrl+j` / `Ctrl+k` | Move the cursor |
| `Esc` | Close the picker |

- The picker starts an agent without the sandbox. `Ctrl+Enter` or `Ctrl+s` uses
  its `sandbox_command`. It is an error if the config has none.
- `Ctrl+n` needs [worktrunk](https://worktrunk.dev). It runs
  `wt switch --create <name>` in the project of the row: the name `feat` in
  `~/git/app` gives `~/git/app.feat` on the branch `feat`, unless your
  worktrunk config has a different `worktree-path`. If the branch exists, its
  worktree is made or used. The project hooks run with no approval prompt
  (`--yes`). `Backspace` in an empty prompt goes back to the list.
- `Ctrl+d` also needs worktrunk. `wt remove` deletes the worktree, and the
  branch if it adds no changes to the default branch. If the worktree has
  changes that are not committed, kmux shows the message of `wt` and asks
  again: `y` then deletes the worktree with `--force`, and the changes are
  lost.
- While no agent runs, the picker stays in the slot and `Esc` only clears the
  filter.

## Status

| Status | Meaning |
| --- | --- |
| `working` | The agent processes a prompt |
| `waiting` | The agent needs an answer from you |
| `done` | The agent completed its turn |
| `paused` | You interrupted the turn |
| none | No report yet |

The status comes from hooks in the agent CLIs. `kmux setup` installs them for
each CLI whose config directory exists:

- **claude**: hooks in `settings.json`
- **opencode**: a plugin (for OpenCode 1.x)
- **pi**: an extension. pi does not report `waiting`.

The hooks run `kmux status`, so `kmux` must be on the `PATH` of the agent.
Run `kmux setup --check` to see if the hooks are installed and current.

The sidebar lists `waiting` agents first, then `done` agents that you did not
look at yet, then `working` agents, then the others. If agents wait and you did
not look at them, the tmux window name shows how many: `kmux [2!]`.

## Configuration

kmux needs no config file. To change the defaults, make
`~/.config/kmux/config.yaml`. See
[docs/configuration.md](docs/configuration.md).

## License

MIT, see [LICENSE](LICENSE). Parts of kmux come from workmux (MIT), see
[resources/WORKMUX-LICENSE](resources/WORKMUX-LICENSE).
