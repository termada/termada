# When something goes wrong

## Doctor

`termada doctor` checks the daemon, its sockets and folders, the agents'
connections, where their detection rules come from, and each agent's pane:

| Doctor says | What it means | Repair |
|---|---|---|
| another pane resumed this same conversation | Two agents write into one conversation, each its own thread; starting either again opens only the thread written last | `termada agent split <pane>` |
| its agent runs with no shell under it | Quitting the agent, or Ctrl+Z, leaves the pane with nothing to go back to | `termada pane restart <pane>` |
| its agent is not saving this conversation | Ending the agent loses the conversation | `termada pane save <pane>` |
| its conversation file is gone | The agent would start again on an empty conversation | none; the agent's own resume list may still have it |

`termada doctor --dry-run` lists the repairs that change nothing you did, and
`termada doctor --fix` runs them. Each is refused while its agent is busy, so
run `--fix` again once those agents are idle. Saving a conversation stays a
command you run yourself: it changes the agent's settings and compacts its
conversation into a summary before starting it again.

Doctor exits with status 1 while it shows something to fix, so a script can
check it.

## What happened to a pane

`termada agent history <pane>` prints what Termada recorded about a pane's
program and its agent's conversation, oldest first: each start and exit, each
conversation the agent moved onto, and its finished turns, with the agent's
last words. Lines marked `*` were asked for by a command; the rest Termada or
the program did on its own. It is the place to look when an agent comes back on
another conversation, or on none.

## Typing is slow when memory is full

Every key goes through Termada's daemon. On Linux with systemd, the daemon
stays out of swap, so typing keeps up while agents fill the memory. Agents can
still be swapped out; one that was takes a moment when you return to it.

Over SSH this needs lingering, since the last logout would otherwise end the
panes with your systemd. Turn it on with `loginctl enable-linger`; it applies
the next time the daemon starts. The daemon log says whether it stays out of
swap.

## Two agents on one conversation

Resuming a conversation in a second pane, or `claude --continue` in a folder
another agent works in, gives two agents one conversation file. Each writes its
own thread into it, and resuming it later opens only the newest thread, so the
other pane's agent would come back without its work. Termada refuses to restart
either pane while both run.

`termada agent split <pane>` gives a Claude Code agent a conversation of its
own: it copies the pane's own thread, the one that ends with the agent's last
reply, into a new conversation beside the first, and starts the agent again on
that copy. The shared file is only read. `--list` shows the conversation's
threads, newest first, with the pane's own marked, and `--thread <id>` copies
another. For other agents, quit the agent in one of the two panes.

## Triage

`termada triage [pane]` gets an agent to work through a problem with you. It
writes two files to a new folder in Termada's data folder, readable by you
alone: a playbook built into Termada, and the facts Termada knows (versions,
what doctor found, and each affected pane's history). Termada redacts the facts
itself: your home folder reads `~`, and user and machine names, the folders your
panes run in, pane names, anything shaped like a key, and the agents' own words
are left out. Then it opens a pane beside the trouble, starts an agent there
(`--agent`, else the pane's own kind, else the one that ran last), and asks it
to follow the playbook. With no agent to start, it prints the request to give one.

The agent reads the facts, asks what you saw, explains what happened against
the history, and proposes Termada's own repair, running it only on your yes.
When the logs do not settle it, it reads Termada's source at your version. It
looks for a matching issue and writes `report.md` in that folder. From there you
choose: add it to that issue, file a new one, have the agent prepare a fix as a
pull request, or nothing. It shows you the exact text and posts only on your yes.

With the daemon down, `termada triage --files-only` still writes the files and
prints what to ask any agent. The bell lists the agents' panes that can lose
work under **WORK AT RISK**; Enter on one starts triage beside it.

## Reporting and fixing

Issues and pull requests follow the repository's `CONTRIBUTING.md`: a bug
report carries `termada --version`, `termada doctor --json`, and the steps, or
a triage report in their place. Testing a change runs a scratch daemon with its
own home, never your own.
