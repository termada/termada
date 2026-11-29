# How it is built

A Cargo workspace. One daemon per user owns all state and writes every change
to a SQLite event log before anyone hears about it; clients receive screen
frames, not raw terminal output, so reconnecting shows the current screen at
once.

| Crate | Job |
| --- | --- |
| `termada-proto` | Protocol types, framing, the model and its event rules, attention order |
| `termada-api` | Public JSON-RPC API schema, client, and CLI projection |
| `termada-config` | Settings, keys, and themes |
| `termada-support` | Whole-file writes, and signatures for the catalog and the release feed |
| `termada-keeper` | The per-pane keeper process that holds the PTY |
| `ghostty-vt` | Bindings to the vendored libghostty-vt terminal engine |
| `termada-agents` | Detection manifests, hook payloads, and connecting agents |
| `termada-review` | Git worktrees and turn checkpoints, parsed diffs, and syntax colours |
| `termada-archive` | Session bundles, the archive key, and archive stores |
| `termada-link` | Termada Link: device keys, QUIC settings, and pairing |
| `termada-core` | The daemon: the SQLite event log, one thread per pane, recovery, and the sockets |
| `termada-tui` | The terminal client |
| `termada` | The command-line binary |
| `termada-fake-s3` | A small S3 server for the archive store tests |

The bundled manifests in `crates/termada-agents/manifests` are also the
published detection rules catalog; [Releasing](releasing.md) says how to
sign it and how releases are cut.

Development checks:

```sh
cargo lint
cargo fmt --all --check
cargo nextest run --workspace
```
