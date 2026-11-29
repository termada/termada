---
name: termada
description: Control Termada workspaces, tabs, panes, parallel coding agents, git worktrees, turn reviews, pull request tracking, paired machines, live events, and native UI prompts via MCP tools or the `termada` CLI and JSON API. Use when operating inside a Termada pane, orchestrating multi-agent tasks, managing background servers, inspecting past sessions, or automating Termada.
---

# Termada

Termada runs coding agents side by side in keeper-backed terminals across local and paired machines, with per-turn isolated git checkpoints, live verified GitHub PR tracking, a 22-tool MCP server, and a self-documenting CLI/JSON API.

## Choose the Right Transport

1. **Inside a Termada pane with Termada MCP connected** → prefer the **MCP tools** (`list_agents`, `start_agent`, `send_message`, `wait_for_agent`, `read_agent`, `answer_request`, `stop_agent`, `submit_result`, `run_command`, `close_pane`, `report_pr`, `watch_pr`, `schedule`, `unschedule`, `list_sessions`, `search_sessions`, `read_session`, `list_workspaces`, `manage_workspace`, `rename`, `organize_session`, `move_session`). They need no shell round-trip, wire automatic lead/worker notifications, and route across paired machines via `machine`.
2. **Capabilities outside MCP or outside a Termada pane** → use the **`termada` CLI** (`--json` for structured output) or **`termada api list | describe | call`** (all 100+ daemon RPC methods):
   - Turn diffs, checkpoints, and undo (`termada turn list/diff/wait/restore`)
   - Live NDJSON event stream (`termada events --json`)
   - Native desktop & 46-col phone dialogs (`termada prompt "Title" --confirm|--text|--choice ... --json`)
   - Terminal screenshots (`termada shot`), themes, layouts, and plugins (`termada plugin`, `termada bar`, `termada layout`)

## Core Workflows

### 1. Delegate Work to Parallel Agents
Always isolate file-editing workers in their own git worktree so two agents never race on one checkout:
1. Spawn with `start_agent(agent, prompt, worktree: true, result_schema?)` (or `termada agent spawn`). Pass `machine` to place the worker on a paired machine.
2. Wait with `wait_for_agent()` (omit `agent` to wake on *any* worker's turn end or permission request; never sleep-poll in a shell loop).
3. Inspect with `read_agent(agent, diff: true)` or unblock with `answer_request`.
4. Send follow-ups with `send_message(agent, message)` (queued until the worker is free).
5. Clean up when done with `stop_agent(agent, close: true, remove_worktree: true)`.

### 2. Run Background Servers & Watchers
- Use your own shell tool for quick one-off commands (`cargo test`, `git status`, `rg`).
- Use `run_command` for dev servers, file watchers, or long-running processes. It opens a **background tab by default** (`background: true`), auto-closes when the command exits (`keep_open: false`), and can wait for a readiness string (`wait_for`).
- Stop long-running command panes with `close_pane(pane)` when finished.

### 3. Track & Monitor Pull Requests
- Whenever you open, push to, or merge a GitHub PR, call `report_pr(url)` (or `termada pane report-pr <pane> <url>`). Termada verifies the PR with GitHub (`gh pr view`) before recording it and keeps its live status, checks, and reviews updated on the chat card.
- Call `watch_pr(agent?)` to receive a notification whenever checks fail/pass, reviews arrive, or new comments are posted.

### 4. Ask the User with Native Prompts
When a script or workflow needs structured confirmation or input that works cleanly on both desktop and phone screens:
```sh
termada prompt "Deploy v0.2.0?" --confirm --json
termada prompt "Target environment" --choice staging --choice production --json
termada prompt "Release notes summary" --text --json
```

### 5. Discover Any Daemon Capability
Never guess JSON-RPC method names or parameters — query the live schema:
```sh
termada api list                  # list every RPC method
termada api describe turn.diff    # print parameters & schema for one method
termada api call pane.list '{}'   # call any method directly
```

## Safety Rules

- **Never restart, stop, or upgrade the user's running Termada daemon** (`termada upgrade`, `kill`) unless explicitly asked.
- **Never SSH manually to paired machines** to control Termada — pass `machine` in MCP tools or `--machine <name>` on CLI commands.
- **Never pair machines autonomously** (`termada machine pair`) — if a machine is missing from `list_agents`, ask the user to pair it.
- **Never use shell `sleep` loops to poll agents or panes** — use `wait_for_agent`, `termada turn wait`, `termada pane run --wait`, or `termada events`.

## Detailed References

- [references/mcp-orchestration.md](references/mcp-orchestration.md) — All 22 MCP tools, structured `result_schema`, PR loops, schedules, and cross-machine rules.
- [references/cli-api-events.md](references/cli-api-events.md) — CLI `--json` commands, `termada api list/describe/call`, `termada events` NDJSON schema, `turn` diffs/restore, and `prompt`.
- [references/customize-and-plugins.md](references/customize-and-plugins.md) — Themes, layouts, drop-in hooks, OSC 7501/7577 status reporting, and `termada-plugin.toml`.
