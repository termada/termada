#!/bin/sh
# Installed by termada; `termada connect @AGENT@` overwrites it.
# Add your own hooks beside this one instead of editing it.
# TERMADA_INTEGRATION_ID=@AGENT@
#
# The agent runs this for each hook event with the event's JSON on stdin.
# termada reads the JSON and reports the agent's state: to its pane inside
# Termada, else to a row under "outside Termada". For a request that waits
# (Claude Code's permission requests) it then waits for an answer given
# outside the pane and prints the agent's reply; an answer in the pane
# itself lets it go with no output. When termada is gone, or the daemon
# does not answer, it exits quietly.
# The agent writes the JSON either way, so read it before leaving.
bin=${TERMADA_BIN_PATH:-@BIN@}
if [ ! -x "$bin" ]; then
  cat >/dev/null
  exit 0
fi
exec "$bin" pane hook @AGENT@ "$@"
