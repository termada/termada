# Install and update

## Install a release

```sh
curl -fsSL https://termada.dev/install.sh | sh
```

Releases are built for Linux on x86_64 and aarch64, as one static binary
that needs no system libraries, and for macOS 13 or later on
Apple silicon and Intel. The script picks this machine's archive from the latest
release, checks it against the release's `SHA256SUMS`, checks that the
binary runs here, and only then puts it at `~/.local/bin/termada`.

On Windows 10 (1803) or later on x86_64, in PowerShell:

```powershell
irm https://termada.dev/install.ps1 | iex
```

It makes the same checks and installs to
`%LOCALAPPDATA%\Programs\termada`, then says whether to add that folder to
your `PATH`. Install agents yourself on Windows: Termada's agent installer
needs a Unix shell.

With [mise](https://mise.jdx.dev), on any of these systems:

```sh
mise use -g github:termada/termada
```

| Variable | Effect |
| --- | --- |
| `TERMADA_VERSION=v0.2.0` | install that release instead of the latest |
| `TERMADA_INSTALL_DIR=<folder>` | install there instead of the default folder |
| `TERMADA_RELEASE_URL=<url>` | take the release files from a mirror or a local folder |

## Shell completion

`termada completions <shell>` prints completion for bash, zsh, fish,
elvish or PowerShell: commands, options and their choices.

```sh
# bash: in ~/.bashrc
eval "$(termada completions bash)"
# zsh: a file named _termada in a folder on fpath, before compinit
termada completions zsh > ~/.zfunc/_termada
# fish
termada completions fish > ~/.config/fish/completions/termada.fish
```

Run it again after an update so new commands complete.

## Update

```sh
termada update     # install the latest release over this binary
termada upgrade    # restart the daemon on it; every pane keeps running
```

`termada update` reads the release feed and its signature, and reads
nothing in the feed before the signature checks against the release key
built into Termada. The archive for this machine must match the SHA-256
the feed signed, and the binary in it must run here and name the feed's
version. Only then does it replace the installed binary, by a rename in
the same folder, keeping the old one beside it as `termada.previous`. An
update that is refused or fails leaves the installed binary as it was and
says so. `[update]` in the config file points it at another feed; see
[Config file](config.md).

### Every paired machine at once

```sh
termada update --fleet
```

This updates every machine in `termada machine list` and then this one, and
switches their daemons; every pane keeps running. Termada must be running on
each of them. Nothing is installed until all of them have answered, and none
switches until all of them have the new build. If a connection drops part of
the way, run it again: machines already on the build are skipped.

`--from DIR` installs binaries you built in place of the release, without
checking a signature. Name each after its platform, such as
`termada-linux-x86_64`, `termada-macos-aarch64` or
`termada-windows-x86_64.exe`, and build them all with the same
`TERMADA_BUILD`.

## Install from source

You need [mise](https://mise.jdx.dev) (for Zig, which builds the terminal
engine) and [rustup](https://rustup.rs). The toolchain versions are pinned in
`mise.toml` and `rust-toolchain.toml`. Without mise, put Zig 0.16.0 on your
`PATH`, or name it in `ZIG`, and skip the first two lines below.

```sh
mise install
export PATH="$(mise where zig):$PATH"
cargo build --release -p termada
install -m 0755 target/release/termada ~/.local/bin/termada
```

To move to a new build, install it the same way. Nothing restarts yet.
Within half a minute a green ↑ appears beside the bell. Open the bell
and choose **Update now**, tap **update** at the top of a phone window,
or choose **Update Termada** in the command palette. Each machine shown
with a new build switches to it. The bell shows progress and a check
mark when the update finishes. A yellow ↑ means a build still needs to
be installed. Open the bell to see which machine needs it.

From a terminal, `termada upgrade` updates this machine.
`termada --version` names the build.

Updating stops the running daemon and starts one from the new binary, and
every pane keeps running: each pane's terminal is held by its own keeper
process, which outlives the daemon. Each window then starts again from the
new binary on the same project, chat, and sidebar (its order and what was
folded), so it draws what the new build draws. A window with a prompt,
menu, or copy mode open waits until you close it. `termada upgrade` says how many panes kept running and which
build it switched from and to. If the new daemon does not start, it names
the log; the panes still run, and the next `termada` starts a daemon.
