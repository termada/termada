# Scripting

The commands that list or report data take `--json`; `--help` on a
command shows whether it does.

```sh
termada workspace new --label api --cwd ~/code/api
termada workspace list
termada pane list
termada pane read <pane> --lines 200
termada pane search <text>
termada pane send-text <pane> 'git status'
termada pane send-keys <pane> Enter
termada pane split <pane> --direction stacked -- htop
termada pane move <pane> --to new-tab
termada pane pin <pane>                 # --off unpins; pane settle works the same way
termada pane snooze --for 1h <pane>     # or until-needed, or off
termada tab new --workspace <workspace> --label logs
termada tab join <tab> --into <tab>
termada pane run <pane> cargo test
termada pane run --wait --json <pane> cargo test
termada pane wait-output <pane> --match 'test result' --timeout 60000
termada pane report-pr <pane> https://github.com/owner/repo/pull/123 --json
termada turn wait <pane> --timeout 120000 --json
termada api list --json
termada api describe pane.send_text --json
termada api call pane.list '{}'
termada prompt "Deploy to staging?" --confirm
termada prompt "Release tag" --text --default v0.2.0 --json
termada prompt "Target" --choice staging --choice production --json
```

`pane run --wait` waits for the command to finish, prints its output (or
JSON with `--json`, including `pane`, `exit_code`, and `output`), and exits
with the command's exit status. `turn wait` waits for a pane's currently
running turn (or next turn) to finish and prints it (full turn JSON with
`--json`). `wait-output` prints the first line that matches (`--regex` for a
pattern) and fails when the time runs out or the pane exits; `--lines`
looks back into the history instead of only the screen.

`termada api list [PREFIX] [--json]`, `termada api describe METHOD [--json]`,
and `termada api call METHOD [PARAMS_JSON | -]` let scripts and agents
discover and invoke any daemon API method at runtime without guessing flags.

`termada prompt` pops a native confirm, text, or choice dialog in the
attached Termada window (desktop or 46-column phone) and returns plain text
or structured JSON (`--json`). It exits 1 if the user cancels (or answers
no to `--confirm` without `--json`).

The attached client can be steered too: `termada pane focus <pane>`,
`pane zoom <pane>`, `tab focus <tab>`, `workspace focus <workspace>`, and
`termada detach`. With several clients attached, the one last typed in
acts; with none, the command fails.

`termada notify <title> --body <text>` shows a notification the way an
agent's is shown, under `[ui.toast]` and `[ui.sound]`: a desktop
notification, a line on the status bar, or nothing during quiet hours. Run
it when a long build or deploy finishes.

Layout commands cover what the keys and menus do: `pane split`, `close`,
`swap`, `resize`, `rename`, and `move`; `tab new`, `rename`, `close`, `move`,
and `join`; `workspace new`, `rename`, and `close`.

`send-text` waits until you stop typing in the pane, and refuses to type into
a pane whose agent is waiting for an answer.

## Following changes

`termada events` prints a JSON line for each change until it is stopped:
`workspace.created`, `.renamed` and `.closed`; the same for `tab`;
`pane.created`, `.renamed`, `.moved`, `.exited` and `.closed`;
`pane.agent_detected` and `pane.agent_status_changed`;
`turn.started` and `turn.finished`; `request.asked` and `request.answered`;
`comment.added`; and `pr.updated`. Each line has its `type`, `at_ms`, and the `workspace`,
`tab`, `pane`, `name`, `agent`, `status`, `previous_status`, `turn`,
`turn_number`, `outcome`, `summary`, `files_changed`, `request`,
`request_kind`, `request_status`, `comment`, `path`, `pr_url`, `pr_number`,
`pr_state`, `pr_draft`, or `pr_review` it concerns, as far as they apply;
an exit has its `exit_code`. `--type` (repeatable) keeps only those kinds,
and `--pane` only one pane's or agent's.

```sh
termada events --type pane.agent_status_changed --pane reviewer |
  while read -r line; do echo "$line" | jq -r .status; done
```

## Another machine

`--machine <name>` before the command sends it to another machine's
daemon: one paired over Termada Link, by the name `termada machine list`
shows, or any ssh host, reached the way `termada --remote` reaches it.

```sh
termada --machine worker agent list
termada --machine worker workspace new --label api --cwd '~/code/api'
termada --machine worker agent prompt reviewer 'Review the diff' --wait
```

It works with the `agent`, `pane`, `workspace`, `tab`, `worktree`,
`request`, `turn`, `briefing`, `notify`, `prompt`, and `events` commands. It never starts the daemon
there and never falls back to this machine. IDs and agent names belong to
one machine, so list them there first; the pane a command runs in does not
count as one of that machine's.

A folder is looked up on that machine, by a full path or from `~`, its
home. Quote `~` so this machine's shell leaves it alone. There, `worktree`
takes `new --workspace` and `remove`, and `turn diff` needs a window on
that machine.
