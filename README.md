# Termada

**Run coding agents side by side, review every turn without touching your branch, and control them across every machine you use — from any terminal or phone.**

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/built%20with-Rust%20%2B%20libghostty--vt-orange.svg)](guide/architecture.md)
[![Agents](https://img.shields.io/badge/coding%20agents-30%20signed%20manifests-green.svg)](guide/agents.md)

[Install](#install) · [Why Termada](#why-termada) · [Agent Skill & MCP](#agent-skill--mcp) · [Guide](guide/README.md) · [Changelog](CHANGELOG.md) · [termada.dev](https://termada.dev)

![Termada on two paired machines, workstation and build-box: the sidebar lists their projects, then Claude Code agents waiting on a plan, an approval and a question, one done, one working on build-box and one settled; beside it, two Claude Code panes, one done and one asking to run the tests](assets/desktop.png)

Termada is a single native Rust binary built on Ghostty's `libghostty-vt` terminal engine. It runs on **Linux** (static `musl` binaries across every distro), **macOS** (Apple Silicon & Intel), and **Windows**, and adapts down to **46 columns** over SSH or mosh on a phone.

---

## Why Termada

- **Per-turn isolated git checkpoints, diffs & undo.** Every agent turn is snapshotted into Termada's own object store — never mutating your branch, index, stash, or `.git/objects`. Review only what the agent changed across worktrees, queue diff comments straight back to the agent, or undo/redo any turn (`R` / `E` / `U`). See [Review](guide/review.md).
- **Zero-downtime process survival (`termada-keeper`).** Each pane's PTY lives in its own lightweight keeper process. Detach, lose SSH, crash the daemon, or run `termada upgrade` to jump to a new build — every running agent and shell survives untouched.
- **30 coding agents via Ed25519-signed manifests.** Zero agent special-casing: 19 agents connect with deep hooks/plugins and MCP (`claude`, `codex`, `opencode`, `cursor`, `gemini`, `copilot`, `agy`, `droid`, `devin`, `grok`, `kilo`, `kimi`, `letta`, `mastracode`, `omp`, `pi`, `qodercli`, `qwen`, `hermes`) and 11 more are detected from screen/OSC rules — updated out-of-band without upgrading the binary. See [Agents](guide/agents.md).
- **Every machine in one sidebar (Termada Link).** Pair machines over direct QUIC with tailnet discovery or attach over SSH. Manage every agent in one sidebar, open remote `localhost` dev servers in your local browser through Link, paste local clipboard images into remote panes, and target any machine with `--machine`. See [Other machines](guide/machines.md).
- **An inbox of true session states.** Know which agent is waiting for approval, an answer, a plan, failed, working, or done. Keep the chats on one job in a group, hand a chat to another agent with its whole conversation, and let idle chats sleep until you come back. `prefix o` jumps straight to the next agent that needs you; the bell keeps what the inbox cannot show, such as a machine that stopped answering.
- **Agent-native control plane (28 MCP tools + self-documenting API + NDJSON events).** Agents can spawn worktree-isolated workers, wait for results with JSON Schema validation, track verified GitHub PRs, run background servers, subscribe to live `termada events`, prompt you with native desktop/phone dialogs (`termada prompt`), and call all 100+ daemon RPCs via `termada api list | describe | call`.
- **Hackable by you or your agent.** One-file themes, named layouts, drop-in event hooks, OSC 7501/7577 status reporting, and plugins that draw their own docks or replace the sidebar, tab bar, and status line. See [Customizing](guide/customize.md) and [Plugins](guide/plugins.md).

### How Termada compares

| Capability | tmux / Zellij | GUI Agent Apps | Termada |
| --- | --- | --- | --- |
| Runs inside any terminal, SSH & mosh (down to 46 cols) | Yes | No (desktop-only / macOS-only) | **Yes** |
| Survives daemon crashes & live upgrades | No (server restart kills panes) | No | **Yes (`termada-keeper`)** |
| Per-turn isolated git checkpoints, diff comments & undo | No | Varies (mutates worktrees) | **Yes (separate object store)** |
| Structured agent states & interactive approval prompts | Scripts only | Yes (few agents) | **Yes (30 signed manifests)** |
| Multi-machine sidebar + remote localhost forwarding | No | No | **Yes (QUIC Link + SSH)** |
| 28-tool MCP + self-documenting RPC API + NDJSON events | No | Partial | **Yes** |

### Architecture

```text
Desktop Terminal · Phone (SSH/mosh) · CLI (`--json`) · 28-Tool MCP · Plugins
                                   │
                                   ▼
       termada daemon  (SQLite event log · QUIC Link · PR & turn engine)
                                   │
                    ┌──────────────┼──────────────┐
                    ▼              ▼              ▼
             termada-keeper   termada-keeper   termada-keeper
            (PTY + ghostty)  (PTY + ghostty)  (PTY + ghostty)
              Claude Code         Codex          dev server
```

---

## A look around

Every picture below is Termada running real Claude Code and Codex agents across two machines paired over Termada Link (`workstation` and `build-box`), drawn in the host terminal's own palette (TokyoNight on desktop, Moshi on phone).

**Review.** `prefix d` opens what the agent's latest turn changed, file by file, beside live chats. Drag its edge to widen it.

![The review panel on the guest-checkout agent's latest turn: its two files with added and removed lines, beside the cart-badge and guest-checkout chats](assets/review.png)

**Chat menu.** Right-click a chat, or tap `⋯` on a phone, to rename, split, move, pin, settle, snooze, undo a turn, or archive it.

![A chat's menu open over the window, on Settle](assets/actions.png)

**Keys & settings.** `prefix ?` searches every key and setting live; press Enter to rebind.

![The keys panel: General, Chats and projects, and each key with its prefix](assets/keys.png)

**Phone over SSH or mosh.** Full-width panes under a compact header counting who needs you, with **switch** for every agent on every paired machine.

<p align="center">
  <img src="assets/phone.png" width="300" alt="The phone layout through mosh: the guest-checkout agent asking to run its tests, under a header saying three agents need you">
  <img src="assets/phone-agents.png" width="300" alt="The phone's agent list: workstation and build-box, then the agents that need you and those done">
</p>

---

## Install

### Linux & macOS

```sh
curl -fsSL https://termada.dev/install.sh | sh
```

### Windows (PowerShell)

```powershell
irm https://termada.dev/install.ps1 | iex
```

Every archive is verified against `SHA256SUMS` and smoke-tested before atomic placement. Subsequent updates use `termada update` (verified against the Ed25519-signed release feed) and `termada upgrade` (restarts the daemon without ending a single pane), or `termada update --fleet` for every paired machine at once. To build from source, see [Install from source](guide/install.md#install-from-source).

## Quick start

```sh
termada                              # start the daemon if needed and attach
termada connect                      # connect hooks & MCP tools for installed agents
termada skill install                # install the Termada agent skill (`SKILL.md`)
termada doctor                       # verify daemon, sockets, and agent hooks
```

The default prefix is `ctrl+b`. Press `prefix ?` for keys, `prefix :` for the command palette, `prefix d` for turn review, `prefix i` for notifications, and `prefix q` to detach while everything keeps running.

## Agent Skill & MCP

Teach any coding agent (Claude Code, Codex, Cursor, OpenCode, Antigravity, etc.) how to orchestrate parallel worktree workers, track verified GitHub PRs, run background servers, query the live RPC schema, and stream events:

```sh
# Install via the built-in CLI (bundled in the binary)
termada skill install

# Or via the Agent Skills CLI
npx skills add termada/termada
```

Script or inspect the daemon from any shell or agent:

```sh
termada api list                     # discover all 100+ JSON-RPC methods
termada api describe turn.diff       # inspect exact parameter schema
termada events --json                # stream live lifecycle events as NDJSON
termada prompt "Ship?" --confirm --json
```

---

## Guide

- [Install](guide/install.md) — Linux, macOS, Windows, terminals, and building from source
- [Using Termada](guide/use.md) — workspaces, tabs, panes, sidebar, bell, search, and keys
- [Agents](guide/agents.md) — all 30 supported agents, hooks, MCP tools, workers, and schedules
- [Review](guide/review.md) — per-turn diffs, diff comments, undo, worktrees, and verified PR tracking
- [Other machines](guide/machines.md) — Termada Link, SSH, remote localhost links, and clipboard images
- [Customizing](guide/customize.md) — themes, layouts, drop-in hooks, and OSC status reporting
- [Plugins](guide/plugins.md) — building custom views, hooks, and actions
- [Scripting](guide/scripting.md) — CLI `--json`, `events`, `prompt`, and `--machine`
- [API methods](guide/api.md) — complete generated RPC reference
- [Config reference](guide/config.md) — every setting and keybinding
- [Archiving](guide/archive.md) — encrypted session bundles and S3/R2 stores
- [While away](guide/away.md) — briefings, quiet hours, and notifications
- [Troubleshooting](guide/troubleshooting.md) — diagnostics and common fixes
- [Architecture](guide/architecture.md) — the 14-crate Cargo workspace

---

## License & Credits

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

Built on Ghostty's `libghostty-vt` (MIT) and informed by [Herdr](https://github.com/herdrdev/herdr) (Apache-2.0) — agent detection manifests, the Rust `ghostty-vt` binding, and API/plugin compatibility. See [CONTRIBUTING.md](CONTRIBUTING.md) for how to contribute and [SECURITY.md](SECURITY.md) for reporting security issues.
