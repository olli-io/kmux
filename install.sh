#!/bin/sh
# Install kmux from this directory, then start the sidebar again so that it
# runs the new build. `respawn-pane` keeps the pane: with `layout: kitty` the
# sidebar is the only pane of the UI session, and a kill closes the session.
set -eu
cd "$(dirname "$0")"

cargo install --path . --locked

pane=$(tmux list-panes -a -F '#{pane_id} #{@kmux_role}' 2>/dev/null |
  awk '$2 == "sidebar" { print $1; exit }')
if [ -n "$pane" ]; then
  tmux respawn-pane -k -t "$pane"
  echo "the sidebar pane $pane runs the new build"
else
  echo "no sidebar pane runs"
fi
