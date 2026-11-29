# Security

## Reporting a problem

Report a vulnerability privately, never in a public issue: use
[Report a vulnerability](https://github.com/termada/termada/security/advisories/new)
on GitHub, or write to security@termada.dev. Say what an attacker can do,
the version (`termada --version`), and the steps that show it.

You will hear back within a week. A fix ships in a release as soon as it is
ready, and the advisory names you unless you would rather it did not.

## Supported versions

Only the latest release gets fixes. `termada update` installs it.

## What Termada trusts

- **The daemon's sockets** are the user's: anyone who can open one can do
  anything the user can, so only the user may open them (mode 0600).
- **Termada Link** pairs machines with a one-time code and pins each
  machine's key after that. A paired machine can run commands in your panes.
- **Releases** are signed. `termada update` installs a release only when its
  feed's signature checks against the key built into Termada, and its
  archive matches the feed.
- **The agent catalog** is signed with a key of its own and checked before
  anything in it is read.
- **Plugins** run with the user's rights. `termada plugin install` shows the
  commands a plugin runs and asks before installing it, and again when an
  update changes them.
