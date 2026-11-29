# Changelog

Each release's section is its release notes. A release is tagged only once
its section has a date.

## 0.1.0 - unreleased

The first release.

- Linux, macOS and Windows builds, with static Linux binaries.
- 31 coding agents, each defined by one manifest.
- Panes that outlive the terminal, the SSH connection, the daemon and a
  restart of the machine, with each agent's conversation resumed.
- A sidebar of every agent by project and state, a bell of what waits on
  you, and `prefix o` to the next one.
- Answer agents' questions, review each turn's changes without touching
  your branch, and comment on a diff for the agent to read.
- Every machine in one sidebar, over ssh or Termada Link, with localhost
  links on another machine opened through Link.
- Works across terminals (empirical startup capability probe, automatic
  Nerd/Unicode icon selection, layered 256-colour fallback surfaces when
  OSC 10/11 is unavailable, truecolor/256/16 quantization, synchronized
  output, tmux OSC 52 passthrough, and clean phone/desktop multi-client
  sizing).
- Self-documenting API CLI (`termada api list`, `describe`, `call`),
  grouped `termada --help`, and a bundled Termada agent skill package
  (`skills/termada/` + `termada skill install|uninstall|show`).
- Full-lifecycle NDJSON event stream (`termada events`), composable wait
  primitives (`termada turn wait`, `termada pane run --wait`), and scriptable
  native UI dialogs (`termada prompt`).
- Verified multi-PR session tracking (`gh pr` hook capture, `report_pr` MCP
  tool, `pane.report_pr` API, GitHub verification before tracking/displaying,
  Open-first ordering with settled-PR capping, live background refresh, and
  OSC 52 link copy over SSH/mosh).
- Actionable bell inbox with keyboard triage (`e` settle, `s` snooze, `x`
  dismiss, `r` read), live MB/% update progress with animated spinner,
  deduplicated findings, and zero stale settled items.
- Auto-closing background MCP command panes (`run_command` + `close_pane`),
  bare-key binding safety guards, Files/Diff repository following when panes
  start outside git, and stripped cross-distro release binaries with
  in-process `termada update` extraction.
- One-file themes, named layouts, and plugins that draw their own views
  or replace the sidebar, tabs and status line.
- Hook files that run on any event, named sessions, `agent spawn`, and
  program status over OSC 7501.
- Signed releases installed by `termada update`, and `termada upgrade` to
  move the daemon onto one without ending a pane.
