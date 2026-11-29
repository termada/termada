# Termada MCP Orchestration Reference

Termada exposes 22 MCP tools when connected via `termada connect`. All tools work across local and paired machines seamlessly.

## Leading Workers
- `list_agents` — Lists every running agent across this machine and all paired machines (name, state, pane, workspace, cwd, title, verified PRs).
- `start_agent` — Starts a new agent pane with a task.
  - Set `worktree: true` whenever the worker will edit files in a git repo.
  - Set `result_schema` (JSON Schema object) to require a validated JSON result via `submit_result`.
  - Set `machine` to run the worker on a specific paired machine.
  - Set `role` to load a reusable role prompt from `~/.config/termada/roles/`.
- `send_message` — Sends a follow-up prompt to a running agent once it is idle. Replies flow back to the lead automatically.
- `wait_for_agent` — Blocks until a specific `agent` (or *any* of your workers when `agent` is omitted) finishes its turn or raises a request.
- `read_agent` — Inspects a worker's recent output, state, turns, and (with `diff: true`) the git diff of what it changed.
- `answer_request` — Answers a worker's pending permission request, question, or plan approval.
- `stop_agent` — Interrupts or closes a worker (`close: true`), and removes its temporary worktree (`remove_worktree: true`) when clean.
- `submit_result` — Called by a worker that was started with `result_schema` to return schema-validated JSON to its lead.

## Background Commands
- `run_command` — Starts a server, watcher, or long-running command in a background tab by default (`background: true`, `keep_open: false`). Pass `wait_for` to wait until a readiness substring appears on screen.
- `close_pane` — Stops and closes a command pane you started once the server or watcher is no longer needed.

## Pull Requests
- `report_pr` — Attaches a GitHub PR URL to your session (or `agent`'s session). Termada verifies the URL with `gh pr view` before recording it and refreshes open PR checks/reviews automatically.
- `watch_pr` — Subscribes to CI check, review, and comment changes on the session's pull request (`stop: true` cancels watching).

## History & Search
- `list_sessions` — Lists running, finished, and archived sessions across machines.
- `search_sessions` — Full-text search across session transcripts and turns on every machine.
- `read_session` — Reads a past or current session's transcript, turns, and summary.

## Workspaces, Naming & Schedules
- `list_workspaces` — Lists workspaces, tabs, panes, and folders across machines.
- `manage_workspace` — Creates, renames, or removes workspaces.
- `rename` — Renames a pane/chat or tab.
- `organize_session` — Pins, settles, or snoozes a session.
- `move_session` — Moves a pane into another workspace or tab.
- `schedule` — Schedules a one-shot or recurring prompt (`cron` or delay) to be sent to an agent later.
- `unschedule` — Cancels a scheduled prompt by ID.
