#!/bin/sh
# Install kmux from this checkout, then start the daemon, the sidebar and the
# slot (pane or kitty window) again so that they run the new build. `respawn-pane` keeps the
# pane: with `layout: kitty` the sidebar is the only pane of the UI session,
# and a kill closes the session.
set -eu
cd "$(dirname "$0")"

cargo install --path . --locked

kmux daemon restart

# `layout: kitty`: the slot is `kmux slot` in a kitty window, not a pane. It
# starts again by itself only for a new protocol version. Start the new build
# in a split of its window, then close it: the new one gets its place, and
# the focus if the old one had it. This needs the remote control of kitty.
for pid in $(pgrep -x kmux || true); do
  case "$(tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline")" in */kmux\ slot\ ) ;; *) continue ;; esac
  var() { tr '\0' '\n' <"/proc/$pid/environ" | sed -n "s/^$1=//p"; }
  to=$(var KITTY_LISTEN_ON) id=$(var KITTY_WINDOW_ID) socket=$(var KMUX_TMUX_SOCKET)
  [ -n "$to" ] && [ -n "$id" ] || continue
  focus=--keep-focus
  kitty @ --to "$to" ls --match "id:$id and state:focused" >/dev/null 2>&1 && focus=
  kitty @ --to "$to" launch --location=vsplit --next-to "id:$id" $focus \
    --cwd="$(readlink "/proc/$pid/cwd")" ${socket:+--env "KMUX_TMUX_SOCKET=$socket"} \
    "$(command -v kmux)" slot >/dev/null &&
    kitty @ --to "$to" close-window --match "id:$id" &&
    echo "the kitty slot runs the new build"
done

panes=$(tmux list-panes -a -F '#{pane_id} #{@kmux_role}' 2>/dev/null |
  awk '$2 == "sidebar" || $2 == "slot" || $2 == "placeholder" { print $1 }')
if [ -z "$panes" ]; then
  echo "no kmux pane runs"
  exit 0
fi
for pane in $panes; do
  tmux respawn-pane -k -t "$pane"
done
echo "the kmux panes run the new build:" $panes
