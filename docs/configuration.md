# Configuration

kmux reads `$XDG_CONFIG_HOME/kmux/config.yaml`, or `~/.config/kmux/config.yaml`
if `XDG_CONFIG_HOME` is not set. The file is optional. Write only the keys that
you want to change; all other keys keep their defaults.

An unknown key or an incorrect value is an error. `kmux`, `kmux new` and
`kmux pick` then print the error and stop.

## Example

```yaml
layout: tmux

sidebar:
  width: 25%
  min_width: 30
  max_width: 70
  align: top
  keys:
    o: xdg-open "$KMUX_DIR"
    e:
      command: code "$KMUX_DIR"
      label: editor

status_dir: /tmp/kmux-$UID/status

project_roots:
  - ~/git
  - ~/work

sandbox_name: srt

agents:
  claude:
    command: claude --continue || claude
    sandbox_command: srt -c 'claude --continue || claude'
  opencode:
    command: opencode
  pi:
    command: pi
```

## Keys

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `layout` | `tmux` or `kitty` | `tmux` | Where the slot is: a tmux pane or a [kitty split](#layout-kitty) |
| `sidebar.width` | percentage, `10%` to `90%` | `20%` | Width of the sidebar as a part of the terminal width. |
| `sidebar.min_width` | number, 10 or more | `30` | Minimum width of the sidebar in columns |
| `sidebar.max_width` | number, `min_width` or more | `60` | Maximum width of the sidebar in columns |
| `sidebar.align` | `top`, `middle` or `bottom` | `middle` | Vertical position of the agent list |
| `sidebar.keys` | map | empty | Your own [sidebar keys](#sidebarkeys) |
| `status_dir` | path | `/tmp/kmux-$UID/status` | Directory for the status files |
| `project_roots` | list of paths | `[~/git]` | The picker lists the directories directly below each root, but not hidden ones |
| `sandbox_name` | text | `srt` | Name that the sidebar shows for an agent started with `sandbox_command` |
| `agents.<kind>.command` | shell command | see below | Starts the agent |
| `agents.<kind>.sandbox_command` | shell command | none | Starts the agent in a [sandbox](#sandbox) |

`<kind>` is `claude`, `opencode` or `pi`. The default commands are:

| Kind | `command` |
| --- | --- |
| `claude` | `claude --continue \|\| claude` |
| `opencode` | `opencode --continue \|\| opencode` |
| `pi` | `pi --continue \|\| pi` |

Each default continues the last conversation of the directory, and starts a
new one if there is none. `r` in the sidebar runs the command of the agent
again: a restarted agent continues its conversation only if its command does
this.

In `status_dir` and `project_roots`, kmux replaces `~` at the start of the path
and `$UID`. It does not replace other variables.

`project_roots` replaces the default list. Include `~/git` if you want to keep
it.

## Sidebar width

The sidebar gets `width` of the terminal, but not less than `min_width` and not
more than `max_width`.

With `layout: tmux`, kmux applies the limits again when the terminal changes
size. With `layout: kitty`, kmux applies them only when it opens the split; then
kitty keeps the proportion.

## Sandbox

kmux has no sandbox of its own. Put the full command, with the sandbox program,
in `sandbox_command`:

```yaml
agents:
  claude:
    sandbox_command: srt -c 'claude --continue || claude'
```

- `kmux new claude --sandbox` uses `sandbox_command`. It is an error if the
  config has none for that kind.
- `kmux new claude` always uses `command`.
- The picker uses `command`. `Ctrl+Enter` or `Ctrl+s` uses `sandbox_command`.
  It is an error if the config has none for that kind.

The sandbox must permit writes to `status_dir`. If not, the sidebar shows no
status for the agent.

## sidebar.keys

Each entry is one character and a shell command. The long form adds a label for
the list that `?` shows. Without a label, the list shows the command.

```yaml
sidebar:
  keys:
    o: xdg-open "$KMUX_DIR"
    e:
      command: code "$KMUX_DIR"
      label: editor
```

- The command runs in `sh`, in the directory of the selected agent. If no agent
  is selected, it does not run.
- `KMUX_DIR` is the directory of the agent. `KMUX_PANE` is its tmux pane id.
- The command has no terminal: its input and output go to `/dev/null`. A
  terminal program must open a window of its own.
- If the command fails, the sidebar shows a message.
- Your key replaces a built-in key with the same character.

## layout: kitty

With `layout: kitty`, `kmux` opens the slot as a kitty split to the right of the
sidebar, not as a tmux pane. The agent pane then stays in its home session, so a
second terminal on that session also shows the agent.

kitty needs these settings in `kitty.conf`:

- `allow_remote_control`
- the `splits` layout in `enabled_layouts`
- `listen_on`, so that `Enter` in the sidebar can move the focus to the split

Run `kmux` in a kitty window that is not in tmux. In other terminals, and in
tmux, `kmux` uses the tmux layout.

To make the same layout in a different terminal, run `kmux` in one split and
`kmux slot` in the other. In that case, `Enter` in the sidebar shows the agent
but does not move the focus. `q` stops `kmux slot` when it shows no agent;
`Ctrl+c` stops it also when it shows the picker.

## Apply a change

`kmux new` and `kmux pick` read the config each time. The daemon, the sidebar
and the slot read it when they start. To start them again, run this in the kmux
checkout:

```sh
./install.sh
```

The agents continue to run.
