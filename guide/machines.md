# Other machines

## From another machine

Termada runs where your agents run, usually a worker. From your laptop:

```sh
termada --remote worker      # attach to the worker's Termada over ssh
termada                      # next time: a window to return to, or the machine used last
termada --local              # this machine's own Termada
```

`worker` is anything `ssh` accepts, such as a host alias from
`~/.ssh/config`; ssh must log in without asking (keys or an agent).
Termada runs `termada gate` there, which starts the worker's daemon if
needed. Install Termada on both machines, at the same version. If
`termada` is not on the worker's `PATH` for ssh commands, it is looked for
in `~/.local/bin`; anywhere else, say where in this machine's config:

```toml
[machines.worker]
termada = "/opt/termada/bin/termada"
```

If the worker cannot be reached, Termada opens anyway with the reason
from ssh on the top line and keeps trying (1 s, doubling to 30 s), so a
window reopened before the network is up connects once it is. Closing
the laptop never ends the window: when the worker has sent nothing for
10 s, Termada drops the connection and reconnects, so after a sleep the
panes come back by themselves. Panes,
files, git, and custom shell commands run on the worker; keys, the
clipboard, notifications, and links open on your laptop. Archive stores
are set up on the worker (`termada storage add` there).

To hand an agent on the worker a screenshot, copy the image on your laptop
and press `ctrl+v` in its pane; a paste with no text, which some terminals
send for an image, works too. Termada sends the image to the worker, keeps
it in that session's attachments folder (`<data>/attachments/<session>/`,
owner-only), and pastes its path. Without an image on the clipboard,
`ctrl+v` reaches the program as usual, and panes on your own machine are
never changed. The clipboard is read with `osascript` on macOS and
`wl-paste` or `xclip` on Linux; images up to 15 MB are sent.
`[keys] remote_image_paste` moves the key, and `""`
turns it off. A session's attachments are removed when it is archived.

The other way works too: when an agent on the worker copies text, which
it puts on the worker's own clipboard, Termada passes it to your
laptop's clipboard. For 30 s after you type or click in a worker pane
from another machine, or from a window under ssh or mosh, the worker's
clipboard is read a few times a second (`pbpaste` on macOS,
`wl-paste` or `xclip` on Linux), and new text goes to that window.
Typing at the worker itself stops this, so copies made there stay there.

## Add a machine

Click **+ machine** beside the sidebar's **Machines** or **Projects**
heading, or choose **Add machine…** in a machine's menu, the command
palette, or New chat's **+ Add a machine** row. The box lists the machines
online on your tailnet that run Linux or macOS, then the Windows ones,
then the hosts in `~/.ssh/config`, leaving out those the window already
shows, by name or by tailnet address; choose one and Termada pairs with
it over ssh, with no code to copy, and the machine joins the window with
its projects. ssh must log in without asking, and Termada must be
installed there, at the same version; the box says so when it is not. A
machine reached by its tailnet name has its ssh host key accepted the
first time, since the tailnet has already proved which machine it is.
**Pair with a code…** takes a code from `termada machine invite` for a
machine ssh cannot reach. From a shell, `termada machine add <host>` does
the same as choosing a host, and a machine paired from a shell joins an
open window the next time New chat or this box opens. With `--install`, a
machine without Termada on the same system and processor gets this build
at `~/.local/bin/termada` first.

Adding a Windows machine over ssh is not supported yet, so one is listed
as **Windows: needs WSL**. Install Tailscale inside its WSL Linux
(`tailscale up --ssh`) and Termada there; that Linux then shows on the
tailnet, and in this box, as a machine of its own. Windows stops WSL
when nothing on Windows holds it open, so keep one `wsl.exe` running
there from a scheduled task that runs `wsl.exe -d Ubuntu --exec sleep
infinity` at startup, whether or not anyone is signed in, with no time
limit (Windows ends a task after 72 hours by default).

Adding a machine pairs it as below: Termada opens an invitation there
over ssh, takes its code, and finds the machine where ssh does, else on
the tailnet.

## Pair a machine

Pairing joins two machines over Termada Link, without setting up ssh.
Link is QUIC on UDP 47610: a session survives a network change, screens
travel as datagrams so a lossy link shows the newest screen instead of
waiting on a lost one, and the laptop shows `last contact N s ago` when the
worker goes quiet. On the
worker:

```sh
termada machine invite           # prints a one-time code, good for 10 minutes
termada machine invite --view    # the laptop may look, but not type or change anything
```

On the laptop, with the code it printed:

```sh
termada machine pair 7KQ4-M2XD-9PTA-H3WN-RC8F
termada                          # the laptop's projects and the worker's
termada --remote worker          # the worker's alone
```

A plain `termada` on the laptop shows every machine paired from it in one
sidebar, each project tagged with its machine, and the sidebar's filter
shows one machine at a time when you want it. A machine with nothing
open yet, or not reached yet, gets a heading too, under **Machines** or
after the projects; the **+** on its row opens New chat on its projects
and folders. Panes on any machine open, split, and take typing as local
ones do; new projects open on the machine of the project you are in.

A machine that is down shows **○ offline** on its heading while the
others keep working, and the bell says why. The window keeps trying it
(1 s, doubling to 30 s), and tries again as soon as you come back to the
window. To try now, click **○ offline** or choose **Try now** in the
heading's menu; if it still does not answer, the bottom line says why:
no answer from it at all, or the computer answers but Termada there
does not.

`pair` asks every online machine on the tailnet; `--host <address>`
names one instead. Five wrong codes withdraw the invitation. The worker
listens only while a device is paired or an invitation is open, and only
to the tailnet and loopback; `[link] listen = "lan"` or `"all"` widens
that, `[link] port` moves it, and `[link] enabled = false` turns it off.

Pairing also gives the worker an ssh key made for the link, allowed only
to run `termada gate` with this laptop's access. When UDP is blocked, the
laptop uses it after 2 seconds and moves back to Link when Link answers
again (it tries every minute).

```sh
termada machine list             # machines this laptop paired with
termada machine inbound          # devices paired with this machine
termada machine revoke <device>  # take a pairing back; its connections end
termada machine remove <machine> # forget a machine and ask it to drop this laptop
```
