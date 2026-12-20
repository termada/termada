# Archive

## Archiving a session

Archiving moves a finished session out of the way: its transcript and
Termada's records go into a bundle in `~/.local/share/termada/archive/`
(owner-only), and its pane closes. The agent's own files stay where they
are until a rule frees them.

```sh
termada archive key                 # once: show the recovery key and confirm it is saved
termada archive add <pane>          # archive the session in a pane
termada archive list                # newest first; --json for scripts
termada archive unarchive <session> # bring it back and resume it
termada archive delete <session>    # forget the record; the bundle files stay
termada archive free                # remove transcripts a store holds, after asking (see Archive rules)
```

In the client, a session's menu and the command palette have Archive,
which asks first because the pane closes. Archived sessions are listed in
the folded Archived group at the bottom of the navigator; Space unfolds it,
search finds them by title, folder, or agent, and their menu has Unarchive
and Delete record (the command palette lists both by title too). Delete removes the session from the list, with Undo for
five seconds; its bundle files stay, and `termada archive delete <session>`
does the same from a script.

The first `termada archive key`, or the first Archive in the client, makes
this machine's archive key and shows its recovery key. Nothing is archived
until you confirm you wrote it down. The key itself stays in the system
keychain, or in `secrets.toml` (mode 0600) in Termada's config folder where
there is none, and stays where it was made: once it is in the keychain, a
keychain that does not answer is reported rather than a second key made in
the file. If the keychain loses it, `termada archive key --import
<file>` puts it back from a file holding the recovery key; it never
replaces a different key.

A session is archived only while its agent is idle: one that is working or
waiting for an answer is refused with what to do. Unarchive opens the
project folder again and resumes the agent; a worktree deleted
since is checked out again from its branch first. It writes a file
back only where none exists; a file with the archived bytes counts as
restored, and any other file stops the unarchive and names its path. A
Codex fork's base session comes back first when its file is missing, and a
Codex rollout shorter than Codex's own history index records is refused as
stale.

## Archive stores

Archived sessions can also go to Amazon S3, Backblaze B2, Cloudflare R2,
any other S3-compatible service, or a machine this one paired with over
Termada Link (see [Pair a machine](machines.md#pair-a-machine)). Stores
and the rules that pick them are in `config.toml`; a store's key is kept in the secret store (`termada
doctor` names it), or read from a named AWS profile, never in the file.

```toml
[[archive.store]]
name = "r2"
kind = "r2"              # s3, b2, r2, or other
bucket = "agent-archives"
account = "<account id>" # r2: the Cloudflare account ID

[[archive.store]]
name = "aws"
kind = "s3"
bucket = "team-archives"
region = "eu-west-1"     # s3 and b2 need the bucket's region
profile = "work"         # take the key from this AWS profile

[archive]
send_to = ["r2"]         # the default rule: one or two stores

[archive.projects."~/code/client"]
send_to = ["aws", "r2"]  # sessions in this folder and below
```

Add stores from the client (Settings, then `a` for Archive storage) or
the command line rather than by hand. Both test the store first (it
writes, reads back, lists, and deletes a 1 KB object) and save nothing
when that fails, saying what went wrong (access
denied, a wrong key, a missing bucket, another region, this machine's
clock). Without `--profile` it asks for the access key, hiding the secret.

```sh
termada storage add r2 --kind r2 --bucket agent-archives --account <id>
termada storage add aws --kind s3 --bucket team-archives --region eu-west-1 --profile work
termada storage add nas --kind other --bucket archive --endpoint https://nas.example:9000
termada storage add studio --kind machine --machine studio
termada storage list                # --json for scripts
termada storage probe r2            # test it again
termada storage remove r2           # refused while a rule sends to it
```

Rules are edited in the file. Once a session is archived, the daemon
uploads its bundle to each store the project's rule names, in the
background and one bundle at a time; bundles over 8 MB go in 8 MB parts,
so an upload cut off by a lost network or a restart goes on from the last
part stored. Each copy is read back and compared before it counts, and a
failed upload is tried again after 30 seconds, then less often, up to
hourly. `termada archive list` shows each store's state (`r2 ✓`, `r2 2/5
parts`, `r2 failed: …`). Unarchiving a session whose bundle is no longer
on this machine, or is damaged, downloads it from the first store with a
checked copy that answers, and checks it before use. An `other` store takes `endpoint = "https://…"` instead. Every store puts
its objects under `prefix` (`termada/` unless set). A project without a
rule, and a config without `[archive]`, keep archives on this machine only.

A `machine` store names a machine from `termada machine list`
(`machine = "studio"`) and needs no bucket or key: the pairing is the key,
and it must give this device full access. Bundles travel over Termada Link
and land in that machine's archive folder, under
`archive/devices/<this device's key fingerprint>/`, so pairing again under
another name still finds them. An upload cut off midway goes on from what
the machine already holds, and the machine hashes its copy for the check.
The machine must be on when the upload or an unarchive runs; until then
the upload waits and is tried again like any other store.

## Archive rules

A rule (the default in `[archive]`, or one per project folder) can do more
than pick stores. A project rule stands alone: a field it leaves out takes
its default, not the default rule's.

```toml
[archive]
send_to = ["r2"]
keep_local_days = 30       # remove the local bundle 30 days after every store has it
free_transcripts = true    # let `termada archive free` remove the agent's own files
auto_archive_days = 14     # archive an agent session idle for 14 days
auto_archive_merged = true # archive an idle agent session once its pull request merges
```

- **Local copy.** With `keep_local_days`, a bundle leaves this machine once
  every store it was sent to holds a checked copy and the days are up;
  unarchive downloads it again. A bundle sent nowhere always stays.
- **Freeing space.** `termada archive free` lists the agent transcript files
  it would remove, with their size, and asks before removing any. Only files
  that a store holds a checked copy of, and that still match that copy, go;
  a transcript that changed since it was archived stays. A Codex session
  others were forked from goes only together with every fork still on this
  machine. Unarchive puts the files back.
- **Archiving on its own.** Agent sessions, never plain shells, are archived
  without being asked once idle for `auto_archive_days`, or, with
  `auto_archive_merged`, once the pull request for the branch Git pushes to
  has merged and the checkout has no later commits or edits. If Termada
  can't verify the push destination, it skips that merge. A session in a
  turn or waiting on you is left alone, and nothing happens
  until the archive key is saved.

The daemon checks these rules when it starts, every hour, and after each
upload is checked.

## Archive bundles

An archived session is one file, a session bundle: a tar stream compressed
with zstd, then encrypted with age to your archive key. Inside:

| Entry | What it holds |
| --- | --- |
| `manifest.json` | First entry. Format version, the session record, agent kind, project, and every other file with its size, SHA-256, and original path |
| `agent/...` | The agent's own transcript files, byte for byte |
| `termada/records.cbor` | Termada's turns, requests, and comments for the session |
| `termada/checkpoints.bundle` | A git bundle of the session's checkpoints, when it has any |
| `transcript.md` | A readable transcript: each turn's prompt, answer, files, and checks |

`termada archive export <bundle> <folder>` unpacks a bundle into an empty
folder and checks every file against the manifest. It uses this machine's
archive key; `--recovery-key <file>` uses a recovery key instead, for a
bundle made on another machine. Without Termada, the `age`, `zstd`, and
`tar` tools open a bundle with the recovery key written as one line, its
spaces removed:

```sh
age -d -i key.txt session.termada | zstd -d | tar -x -C out
```
