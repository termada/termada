# While you were away, and search

## While you were away

The briefing lists what happened since you last looked: what needs you now,
turns that failed or whose tests or lint failed, agents stopped by a usage
limit or whose program ended unexpectedly, turns that finished, and the
files and lines changed per project. Each session gets one line, under the
first of those that fits. It is built from the daemon's saved state, so it
is complete after restarts.

It covers every machine: the client asks each machine in its sidebar, and
`termada briefing` asks this machine and every machine paired from here.
With more than one machine, each line starts with its machine's name. A
machine that is not connected, or does not answer within 5 seconds, is
named at the top instead of being left out quietly.

Open it from the command palette ("While you were away"), or bind the
`briefing` action to a key in `[keys]`. Arrows move between lines, Enter
shows the session's pane (a turn opens in the review panel), and Esc
closes it. Closing it marks it seen on each machine: the next briefing
starts from there, or from a day back if you have never closed one.

```sh
termada briefing                  # since the last briefing you closed
termada briefing --since 2h       # or 30m, 1d
termada briefing --json
```

## Search

Find text in every pane's screen and history: "Search this project's
panes" or "Search every pane" in the command palette, or bind
`search_workspace` or `search_all` in `[keys]`. Every pane searches on its
own machine, and "every pane" asks every machine in the sidebar; a machine
that is not connected is named at the top. Lower case matches any case; a
capital letter matches exactly, as in copy mode. Arrows move between the
lines found, and Enter opens copy mode on that line with the search set,
so `n` and `N` go to the next and previous match.

```sh
termada pane search 'connection refused'
termada pane search Error --workspace <workspace> --json
```

Each pane gives at most 100 lines and each search at most 1,000; the
results say when there were more.
