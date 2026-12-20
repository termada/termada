# Contributing to Termada

## Something went wrong

Start with `termada doctor`: it names what is wrong with the daemon, its
agents' connections and each agent's pane, and the command that repairs each.
[When something goes wrong](guide/troubleshooting.md) explains what it says.

For anything doctor does not repair, `termada triage` starts an agent beside
the trouble with a playbook and the facts Termada knows, redacted for sharing.
It works through the problem with you, reads the source at your version, and
writes a report. With your yes, it files the report or prepares a fix.

To report a bug without triage, use the **Bug** form, with `termada --version`,
`termada doctor --json` and the steps that show it. Read what you paste first:
doctor prints your folders.

## Changing Termada

1. Build it: the Rust toolchain in `rust-toolchain.toml`, and Zig and
   nextest from `mise.toml` (`mise install`).
   [Install from source](guide/install.md#install-from-source) has the
   details.
2. Prove the change on a private daemon, never on the one you use.
   `scripts/dev up` starts one for this worktree, and
   `scripts/dev replay claude-edit-file` plays a free agent through a real
   turn. [AGENTS.md](AGENTS.md) has the rest.
3. Prove a change by running Termada and saying what it showed. Add a test
   where a behaviour needs one to stay put, such as a bug fix that could
   quietly come back: one test of that behaviour, named for what it does,
   that fails before the fix. Not one per function, and no comments telling
   the bug's story; that belongs in the pull request. Prefer direct behavioral
   assertions over full-screen golden `.txt` snapshots.
4. Run the checks CI runs. The Oh My Pi test runs its TypeScript extension
   with Node.js (`mise install`, or Node.js 22.18 or later on your `PATH`).

   ```sh
   cargo lint
   cargo fmt --all --check
   cargo nextest run --workspace
   ```

   `cargo test --workspace` runs the same tests, one binary at a time.

5. Update the [guide](guide/README.md) when what a user sees or types changes.

## Adding an agent

An agent is one file, `crates/termada-agents/manifests/<id>.toml`, and its line
in `BUNDLED` in `crates/termada-agents/src/identity.rs`. Copy the closest
manifest:

- `[[rules]]` read its state off the screen.
- `[tool]` says how it is installed.
- `[agent]` holds its start and resume commands, and what Termada can do with
  it. Termada runs these commands itself, so it reads them only from manifests
  built into the binary.

Check the rules with `termada agent explain --file <screen.txt> --agent <id>`.
`committed_catalog_is_signed_and_current` fails until a maintainer signs the
catalog.

## Pull requests

- **Fix one problem.** Include every change the fix needs, its test and its
  guide update; a second fix or a cleanup is its own PR.
- **Bug fixes are welcome.** For a feature, open an issue first and wait for a
  maintainer to agree.
- **Show what you saw.** Say how you found the bug, what you ran, and what it
  showed. "Tests pass" is not evidence.
- **You answer for the code**, whether you or an agent wrote it.
- **The title is the commit.** Each PR is squashed into one commit on `main`,
  named by the PR title and its number. Write the title as
  `type(scope): what now happens`, in plain language, such as
  `fix(sidebar): a folded heading stays folded after a restart`.
- **The description says why.** Fill in the template: the problem, the
  change, its scope, and how you verified it. Commits on the branch are yours
  to arrange; they are not kept.

By contributing you agree that your contribution is licensed under the Apache
License 2.0, as Termada is.
