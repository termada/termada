# Releasing

Two things are published, each signed with its own Ed25519 key: the
detection rules catalog, which running copies check every six hours, and
releases, which `termada update` installs. Keep both keys out of the
repository, and back them up: a copy of Termada trusts only the public
half built into it (`CATALOG_KEY` and `RELEASE_KEY`).

## Detection rules

The bundled manifests in `crates/termada-agents/manifests` are the
published catalog. After changing one, raise its `version` and sign the
catalog again:

```sh
cargo run -p termada-agents --example catalog -- sign <catalog key file>
```

Commit the manifest with the new `index.toml` and `index.toml.sig`. Running
copies take it from `main` at their next check.

## A release

1. Raise `version` under `[workspace.package]` in `Cargo.toml`, and date
   its section in `CHANGELOG.md` (`## 0.2.0 - 2026-12-01`), which becomes
   the release notes. Commit both and wait for CI to pass on `main`.
2. Rehearse it: run the Release workflow by hand on `main`
   (`gh workflow run release.yml --ref main`). It does everything a
   release does but publishes a pre-release tagged `preview-<commit>`,
   which `termada update` never offers. Install it on a clean machine
   with `TERMADA_VERSION=preview-<commit>` before `sh`, and check that
   `termada update` reads its feed when `[update] feed` names the
   preview's `release.toml`.
3. Tag the commit and push the tag:

   ```sh
   git tag -a v0.2.0 -m "Termada 0.2.0"
   git push origin v0.2.0
   ```

4. The Release workflow checks that the tag matches the workspace version
   and that the changelog section is dated, builds the five archives on native runners, signs
   `release.toml` with the release key, and opens a draft release with
   the archives, `SHA256SUMS`, `release.toml`, and `release.toml.sig`.
   It runs only in `termada/termada`.
5. Check the draft, then publish it. The install scripts and `termada update` see
   a release only once it is published.

## The site

termada.dev is maintained in its own repository and serves `scripts/install.sh`
and `scripts/install.ps1` directly from `termada/termada`.

## Setting up signing

The workflow signs with the `TERMADA_RELEASE_KEY` secret of the `release`
environment; required reviewers on that environment gate every release.
Once:

```sh
base64 < <release key file> | gh secret set TERMADA_RELEASE_KEY --env release --repo termada/termada
```

A new key is made with `cargo run -p termada-support --example sign -- new-key
<file>`, which prints the public half. The signing step refuses a key whose
public half is not `RELEASE_KEY`, so a feed no copy can check is never
published.

To move to a new release key, ship one release signed with the old key
whose `RELEASE_KEY` is the new one, then change the secret. Copies older
than that release must update through it.
