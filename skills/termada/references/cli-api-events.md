# Termada CLI, Self-Documenting API & Event Stream Reference

Most read commands accept `--json` for machine-readable output and `--machine <name>` to target any paired machine.

## Self-Documenting JSON API
```sh
termada api list [PREFIX] [--json]       # List RPC methods (e.g. `termada api list turn.`)
termada api describe METHOD [--json]     # Show full parameter schema for one method
termada api call METHOD [PARAMS_JSON|-]  # Call any daemon method directly
termada api schema --json                # Full JSON Schema (requests, replies, events)
termada api schema --markdown            # Markdown reference for every RPC method
```

## Composable Wait & Review Commands
```sh
termada turn list [--pane ID] --json
termada turn diff <TURN_ID> [--also]     # Patch of agent-authored edits (or all edits with --also)
termada turn wait <PANE_ID> --json       # Block until the pane's current turn finishes
termada turn restore <TURN_ID>           # Roll back files to before a turn (undoable)
termada pane run <PANE_ID> "<CMD>" --wait --json
termada pane report-pr <PANE_ID> <GITHUB_PR_URL>
termada pane list --json
termada agent list --json
termada request list --json
termada briefing --json
```

## Live NDJSON Event Stream
Subscribe to real-time daemon lifecycle events as newline-delimited JSON:
```sh
termada events --json
termada events --type turn.ended --type pr.updated --json
termada events --pane <PANE_ID> --json
```
Key event kinds: `session.activity`, `session.renamed`, `turn.started`, `turn.ended`, `turn.checked`, `request.opened`, `request.resolved`, `pr.updated`, `pane.created`, `pane.closed`, `pane.renamed`, `pane.exited`.

## Scriptable Native UI Prompts
Render a native modal dialog in the focused Termada window (works on desktop and 46-column phones):
```sh
termada prompt "Ship release?" --confirm --json
termada prompt "Pick environment" --choice dev --choice prod --json
termada prompt "Commit message" --text --default "fix: ..." --json
```
Exit code `0` returns JSON with the user's choice/text; cancelling returns non-zero.
