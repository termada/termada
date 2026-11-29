---
name: test-termada
description: Build Termada and prove a change to it on a scratch daemon, never the user's own. Use when changing Termada's code and you need to run it, reproduce a bug, check a fix in a real window, or simulate agents and their hooks.
---

# Testing Termada

The person you work for most likely runs Termada right now, with agents in its
panes. Their daemon, panes, agents' settings and conversations are theirs: a
test never touches them. `scripts/dev` runs this checkout on a private home, one
per worktree, and clears the environment for every command it runs.

## Build and check

Termada needs the Rust toolchain in `rust-toolchain.toml`, and Zig and nextest
from `mise.toml` (`mise install`, then put `mise where zig` on `PATH`).

```sh
cargo lint
cargo fmt --all --check
cargo nextest run --workspace
```

The integration tests in `crates/termada/tests` start their own daemons on
temporary homes; follow them when a behaviour needs a lasting test. Do not
rebuild while the suite runs: the tests start `target/debug/termada`.

## Run it

```sh
scripts/dev up                     # build, start a window and its daemon
scripts/dev run pane list --json   # any termada command, on the dev daemon
scripts/dev screen                 # what the window shows
scripts/dev keys C-b i             # press keys in the window, as tmux names them
scripts/dev attach                 # look at it yourself (detach with C-b d)
scripts/dev where                  # the private home's folder
scripts/dev stop                   # close its panes and end its daemon
scripts/dev reset                  # stop, and delete the private home
```

Panes open in a small git project under the private home, with `hello.txt`
committed, so a turn has something real to change.

## Agents without an account

Never start a real agent for a test: it would use the person's account. Play a
scenario instead:

```sh
scripts/dev replay claude-edit-file
scripts/dev run agent list --json
scripts/dev run turn list --json
```

The replay agent runs under the agent's name, so detection sees it as that
agent. It sends each hook payload through the real `termada pane hook`, and
writes real files, so states, turns, checks and the review panel all work.

A scenario is `crates/termada/examples/replay/<agent>-<name>.jsonl`, one step
per line: `print`, `sleep_ms`, `write`, or `hook`. `$CWD`, `$HOME` and
`$SESSION` are filled in. Add one when a change needs a flow none of them plays.

To report a single hook by hand:

```sh
scripts/dev hook "$PANE" claude '{"hook_event_name":"Stop","session_id":"s1","last_assistant_message":"done"}'
```

## Never

- Run a test daemon on a copy of the person's database, or point one at their
  data folder.
- Restart, upgrade or stop the person's daemon, or send their panes anything.
- Run `termada connect` outside `scripts/dev run`: it edits agents' settings.
- Kill processes by name. `scripts/dev stop` ends only what its home names.
- Read agents' sign-in files, keychains, `~/.ssh` or `~/.aws`.

## Report

Say what you ran, what the window or the commands showed, and which suite
targets passed.
