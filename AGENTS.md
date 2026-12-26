# Termada

Termada runs coding agents side by side and shows you what they did. A daemon
keeps every agent alive and records its work. The terminal window is one client
of that daemon, and any other client can use the same API.

[CONTRIBUTING.md](CONTRIBUTING.md) covers building Termada and what a pull
request needs. The [guide](guide/README.md) covers what users see.

## What makes Termada worth using

Protect these. A change that weakens one needs a very good reason.

1. **Review by turn.** Every prompt an agent answers becomes a turn with its own
   checkpoint, diff, test results and undo.
2. **Agents survive.** Each pane's program is held by its own small keeper, so a
   daemon crash or an upgrade does not end the agent.
3. **True session states.** Working, blocked, idle, done and failed come from
   what the agent reports, and fall back to reading the screen.
4. **Every machine in one place.** Termada Link joins machines directly, and a
   pane on another machine works like a local one.
5. **Every agent.** No agent is special. What differs between them lives in
   signed manifests.
6. **Yours to change.** Themes, keys, the sidebar and plugins are files and
   commands that you or your agent can edit.

## Words we use

- **you** is the agent reading this file.
- **user** is the person running Termada.
- **agent** is a coding agent running in a pane.
- **daemon** is the one process per user that owns all state.
- **keeper** is the small process that holds one pane's terminal.
- **client** is anything that talks to the daemon, such as the terminal window.
- **workspace**, **tab** and **pane** are the window's shape, largest first.
- **session** is one agent's conversation in a pane.
- **turn** is one prompt and everything the agent did to answer it.
- **request** is a question or permission prompt an agent is waiting on.
- **machine** is a computer joined over Link or SSH.
- **manifest** is the signed file that says how to detect and connect an agent.

## Three ways to hurt yourself

1. **Touching the user's Termada.** They are probably running it right now, with
   agents working in it. Never restart, upgrade or stop their daemon, send their
   panes anything, or point a test at their data. Use `scripts/dev`.
2. **Breaking recorded history.** The event log is read back after every
   upgrade, and keepers outlive the daemon that started them. Never change what
   an existing event or keeper message means. Add a new one.
3. **Special-casing an agent.** If a fix names one agent in code, it belongs in
   that agent's manifest under `crates/termada-agents/manifests`.

## Hit every surface

A feature is not done until it works everywhere it shows:

- the window, at full width and at 46 columns, because people use it from a phone
  over mosh, where window chrome must not use reverse video
- the `termada` command, with `--json` where it reads something
- the API, whose schema and `guide/api.md` are printed by
  `termada api schema`
- the tools agents call over MCP
- a pane on another machine
- what survives a restart: every window setting does

Doc comments on clap arguments and API types become `--help` text and the API
schema. Write them for the person who reads those.

## Running it

`scripts/dev` runs this checkout on a private home, one per worktree:

```sh
scripts/dev up                        # build, and start a window and daemon
scripts/dev replay claude-edit-file   # a free agent makes a real turn
scripts/dev run turn list --json      # any termada command
scripts/dev screen                    # what the window shows
scripts/dev keys C-b i                # press keys in it
scripts/dev reset                     # stop, and delete the private home
```

Never start a real agent to test a change: it would use the user's account. A
replay agent plays a scenario from `crates/termada/examples/replay` through the
real hook command and writes real files, so states, turns, checks and review all
run for free. The `test-termada` skill has the details.

To dogfood a build in the user's own window without touching their running
daemon, back up `~/.local/bin/termada` and install the release binary there.
Termada detects the replaced binary on disk and enables **Upgrade** in the bell
menu so the user switches when ready.

## Test data

Fixtures use `/home/me` and made-up names. No real paths, hostnames, customers or
credentials. Tests never touch the real `~/.claude`, `~/.codex`, `~/.ssh`,
`~/.aws` or keychain.

## Proving a change

- Run the real thing and say what it showed.
- A bug fix whose behaviour could quietly break again comes with one test of
  that behaviour, named for what it does, that fails before the fix. An
  obvious or visual fix is checked on screen instead.
- Test names and comments say what the code does, never the bug's history;
  that goes in the pull request.
- Do not add a test per function, or tests that mostly exercise mocks.
- Do not add new full-screen golden `.txt` snapshots. Assert the specific
  behavior, text, or bounds directly in Rust so small copy changes do not churn
  unrelated snapshot files.

Before you finish:

```sh
cargo lint
cargo fmt --all --check
cargo nextest run --workspace
```

## Pull requests and commits

- **Never push directly to `main`.** Open a pull request from a branch and let it
  be squash-merged after CI passes and a maintainer approves.
- **One problem per PR.** Fix one bug or add one feature with everything it needs
  (daemon, window, agents, test, and guide update). Keep a second fix, refactor,
  or cleanup in its own PR. Keep PRs small enough to review in one sitting.
- **Titles state behavior, not mechanism.** Because every PR is squash-merged,
  the PR title becomes the commit on `main`. Use one `type(scope): what now
  happens` in plain language from the user's side, with a single scope (never
  comma-stuffed scopes like `feat(pr,mcp)` or `feat(api,cli,tui)`), no trailing
  period, and no issue number:
  - `fix(sidebar): a folded heading stays folded after a restart`
  - `perf(core): searches no longer rewrite the session index`
  - `feat(agents): agents can read past sessions on every machine`
  Say the behavior ("closing a split activates its neighbour"), not the
  mechanism ("use index instead of last()").
- **PR descriptions have four sections in order:**
  1. **Problem**: what goes wrong or is missing, what was expected, and steps on
     a fresh install.
  2. **Change**: the idea in a sentence or two, then only the files and
     functions a reviewer needs to find (not a line-by-line diff tour).
  3. **Scope**: `Closes #N` (or why no issue), what it leaves out, dependencies,
     and protocol/storage/multi-machine impact.
  4. **Verification**: exact commits, failing test before the fix and passing
     after, and real `scripts/dev` output on made-up data. Mention what wasn't
     tested only when it matters to this change. Never write "Tests pass" alone.
- **Public repository hygiene.** Everything in a commit, PR title, PR body,
  test fixture, or guide is public forever. Write for a stranger:
  - No real hostnames, user names, home or scratch paths, Tailscale names,
    employer or client projects, real prompts, session IDs, or account details.
  - No notes about private conversations ("agreed in chat", "the user asked",
    "I tried") and no AI, model, or harness attribution anywhere.
  - Grep the PR body, commit log, and added diff lines before pushing.
- **CI cost.** Docs-only edits (`**.md`, `guide/`, `site/`) skip CI — put them
  in their own PR. Batch fixes locally before pushing to an open PR.

## Where code lives

| Crate | What it owns |
| --- | --- |
| `termada-core` | The daemon: event log, one thread per pane, recovery, sockets |
| `termada-keeper` | The process that holds a pane through a crash |
| `termada-proto` | The protocol, the model, and how events change it |
| `termada-api` | The public API and its schema |
| `termada-agents` | Detecting, connecting and resuming agents |
| `termada-review` | Git worktrees, turn checkpoints, diffs and syntax colours |
| `termada-link` | Machines: device keys, QUIC and pairing |
| `termada-archive` | Finished sessions, encrypted |
| `termada-config` | Settings, keys and themes |
| `termada-support` | Whole-file writes and signatures |
| `termada-tui` | The terminal client |
| `termada` | The one binary and its commands |
| `ghostty-vt` | The vendored terminal engine |
| `termada-fake-s3` | An S3 server for tests; it never ships |

Three tables route most changes:

- `crates/termada-proto/src/apply.rs`: how each event changes the model
- `crates/termada-core/src/domain/mod.rs`: what each command decides
- `crates/termada-tui/src/control/mod.rs`: what each key or menu action does

## Taste

- One product and one binary. Add a crate only when something else must use it
  without the rest.
- One owner per file; split along real seams before a file grows past ~500–600
  lines of mixed responsibilities.
- Prefer deleting to adding. Do not keep code for a caller that does not exist.
- Respect existing architectural boundaries: do not bolt on speculative
  heuristics (like scrollback scraping or polling shared folders for idle
  sessions) to paper over an edge case.
- Strong defaults first, then a way to change them.
- A window draws as a pure function of its view.
- Say what is wrong and how to fix it in every error.
- Update the guide when what a user sees or types changes.
