# Changelog

Each release's section is its release notes. A release is tagged only once
its section has a date.

## 0.2.0 - unreleased

The sidebar

- The sidebar has two tabs: Inbox, with every chat by what it needs from
  you, and Projects.
- Chats on one job can be kept in a group, across projects and machines. A
  worker joins the group of the chat that started it, and a whole group can
  be renamed, pinned, snoozed or settled at once.
- The bell shows only what the sidebar does not: a chat that could lose
  work, a machine that stopped answering, and agents to connect or update.
- An update to Termada shows at the bottom of the sidebar, with its
  progress.
- Opening a folder that is already a project adds a tab to it instead of a
  second project.
- On a phone, the header's counts stop at the buttons beside them.

Agents

- A chat can be handed to another agent with its whole conversation, from
  its menu or by asking the agent.
- Two settings free memory: `resume_agents_on_restore = "on_demand"` leaves
  chats waiting after a restart until you resume them, and
  `sleep_after_minutes` lets idle chats sleep. Both are off by default.
- Agents can steer working agents, read their messages during a turn, start
  chats that stand on their own, and list and manage a group of chats.
- A message to an agent waits while it asks a question, and a reply finds
  its sender after a restart.
- Questions and command approvals stay in the sidebar until answered.

Pull requests and review

- Pull requests open in the panel beside the chat: summary, timeline, code
  and actions such as merge.
- A failed GitHub Actions check opens at the step that failed, with its log,
  and can be sent to the agent or rerun.
- Pull requests are found across worktrees, repositories, longer commands
  and filtered output, and stay with the chat that owns the work.
- Restoring a turn keeps files another chat has changed since, and a turn
  that cannot be compared says why.

Machines and updates

- `termada update --fleet` updates every paired machine and this one.
- A window too narrow for a chat reflows it instead of resizing it for
  everyone, and chats keep their size beside the review panel.
- A machine whose projects cannot be loaded says why, and long histories
  no longer keep a window from opening.

This version changes how windows and machines talk to each other. Update
paired machines together; until then, a machine on 0.1.0 still shows its
chats, and says so where a feature needs the newer version.

## 0.1.0 - 2026-11-29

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
