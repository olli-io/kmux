#!/bin/sh
# Install kmux from this checkout, then start the sidebar and the slot pane
# again so that they run the new build. `respawn-pane` keeps the pane: with
# `layout: kitty` the sidebar is the only pane of the UI session, and a kill
# closes the session. The sidebar replaces a daemon of an older build.
set -eu
cd "$(dirname "$0")"

cargo install --path . --locked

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
