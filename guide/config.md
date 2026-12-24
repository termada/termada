# Config file

Termada reads `config.toml` from `$TERMADA_HOME`, else
`$XDG_CONFIG_HOME/termada`, else `~/.config/termada`. Sections include
`[keys]` (the prefix, bindings by action name, `remote_image_paste`, and
`[[keys.command]]` custom commands), `[ui]`
(sidebar width and its bounds, below, tab bar position, pane borders, confirmations, window title,
mouse, `quiet_after_minutes`, when a silent working agent says quiet, 0
turning it off, and `icons`: `"auto"` (the default) uses Nerd Font icons in
Ghostty and WezTerm and universal Unicode elsewhere (or `TERMADA_NERD_ICONS=1`
to opt in), `"nerd"` always draws Nerd Font icons, and `"plain"` uses plain
Unicode in every terminal), `[ui.toast]` (desktop notifications, quiet hours, muted workspaces,
`delay_seconds`, the notice `command`, below), `[ui.sound]` (below),
`[terminal]` (shell and new-pane folder), `[advanced]` (scrollback and saved
output), `[worktrees]` (where new worktrees go, and `copy`, the ignored
files they get; see [Worktrees](use.md#worktrees)), `[projects."<folder>"]`
(a repository's own settings, such as `setup`, by its main checkout's
folder; see [Worktrees](use.md#worktrees)), `[link]` (Termada Link: `enabled`, `port`, `listen`;
a changed port takes effect when the daemon restarts), `[client]`
(`terminal_command`, which opens windows for `termada restore`),
`[server]`, `[session]` and `[remote]` (below),
`[agents]` (the detection rules' catalog), `[naming]` (who names chats,
and rules of your own; see [Chat names](agents.md#chat-names)), and `[update]` (where
`termada update` looks for releases: `feed`, the `https://` or `file://`
URL of a `release.toml`, and `key`, the public key in hex it must be
signed with; both default to the published releases). The daemon checks
that feed every six hours and the window says when a newer release is
out; `[update] version_check = false` stops it, and
`manifest_check = false` stops the background check for newer agent
detection rules.
Termada publishes one release feed, so `channel` has no other value than
`"stable"`.

## Changing settings

Most settings change without opening the file. `prefix s` opens
Settings: the sections on the left, and on the right their settings, with
what each does, its default, and when a change applies. Enter changes the
highlighted one, Backspace puts it back to the default, and `/` searches
every section. On a narrow window the sections come first and Enter opens
one.

`prefix ?` opens Keys, ready to type what to find: every action under its
group, with its keys as you press them, `ctrl b` then `n`. Enter (or a
click) on an action and its row asks for the new keys; press them, the
prefix and then a key for a prefix key. A key another action has says
whose it is in the row, and Enter moves it, Esc keeps it. Tab leaves the
search for the list, where `a` adds a key, `x` leaves the action with
none, and Backspace puts its default back.

The prefix is the first row: Enter, then press the key you want. It takes
ctrl and a letter other than h, i, j or m, `ctrl+space`, `ctrl+\`,
`ctrl+]`, `ctrl+^`, `ctrl+/`, alt and a letter or digit, or `f1` to `f12`,
the keys every terminal can send and typing can spare. Pressing the prefix
twice sends it to the agent, also from a focused review panel.

`termada config` does the same from a shell:

```sh
termada config list --changed          # what your file changes; --keys, --json
termada config set ui.pane_borders always
termada config set keys.prefix ctrl+a
termada config set keys.new_tab "prefix+c, cmd+t"
termada config reset ui.sidebar_width
termada config path                    # the file in use; edit opens it
```

Both change the file and nothing else, on the device they run on: its
windows and its daemon read it. Another machine's file is changed on that
machine, or with Edit on one of its panes. Each change is checked by
loading the result: one that would not load, such as a width under the
narrowest or a key that is not a key, is refused with the reason and the
file is left as it was. Comments and order are kept, and a setting put
back to its default leaves the file, so the file holds only what you
changed. Every window then loads it, as below. Most changes show at once;
the shell for new panes, and Link's port and resuming agents when Termada
restarts. Lists and tables, such as `[[keys.command]]`, `[theme.custom]`,
`[ui] tab_bar_right` and machines, are changed in the file.

The window takes its colours from the terminal it runs in. When it starts,
it runs a short one-round-trip startup probe to ask for the terminal's
background and text colours (OSC 10/11), synchronized output support
(`DECRQM ?2026`), terminal identity (`XTVERSION`, even over SSH or tmux),
and empirical glyph width, then re-checks colours on focus and every 5
seconds so a theme change or a switch between light and dark shows within
seconds. Panels and muted text are mixed from those two colours; marks and
highlights use the terminal's 16 colours. A terminal that does not answer
OSC 10/11 (such as Terminal.app, tmux, or mosh) gets layered 256-colour
dark/light surfaces (or 16-colour fallbacks on 16-colour terminals) instead
of a flat background. `[theme] name` picks one of
the built-in themes instead (`auto_switch` with `dark_name` and
`light_name` picks by the terminal's background), and `[theme.custom]` sets
single colours over either.

A theme can also be one file. Put `themes/mine.toml` beside `config.toml` and
set `[theme] name = "mine"`, or pick it in Settings:

```toml
base = "nord"        # the built-in theme it starts from
accent = "#ff7a59"
panel_bg = "#1b1f27"
```

Any role `[theme.custom]` takes can be set, and `[theme.custom]` still wins.
Saving the file changes the window within seconds.

Programs in panes can show images with the Kitty graphics protocol, as they
can in Ghostty or Kitty. The window asks the terminal it runs in whether it
shows them, once when it starts, and draws each pane's images in place, cut
to the pane, while that terminal does. Popups, prompts and copy mode hide
them while open, and a floating pane, a notice or the bell hides the ones
under it. A terminal that does not answer, such as one reached over mosh or
inside tmux, gets none, and nor does the phone layout. Images from another
machine come over ssh or Termada Link like its screens.
`[terminal] kitty_graphics = false` turns them off: new panes stop reading
them and windows stop asking.

When `gh` is installed, new panes prepend `<data>/shims` to `PATH` with a
transparent `gh` symlink to `termada` so pull requests created via
`gh pr create` inside a pane attach directly to that session — across every
agent, worktree, and sibling repository — while all other `gh` commands pass
directly to real `gh` via `exec`. For `zsh`, `bash`, and `fish`, Termada also
injects launch-time shell integration (without modifying user dotfiles) so the
shim stays ahead of `PATH` even when tool managers such as `mise`, `brew`,
`asdf`, or `direnv` update `PATH` during startup or prompt hooks.
`[terminal] track_cli_prs = false` turns this off so new panes leave `PATH`
and shell startup untouched.

The window also passes those colours to every machine it shows, so a
program in a pane that asks for the background colour (OSC 11) or for light
or dark (`CSI ? 996 n`) is answered with the terminal's, and one that turned
on mode 2031 hears `CSI ? 997 ; 1 n` or `2 n` when it flips. An agent set to
follow the terminal's theme changes with the system. The window last
reporting decides: each one reports when its colours change and when it
comes back into focus.

Each pane's last 10,000 lines of output are saved to
`<data>/panes/<pane>.log` (owner-only) at most every five seconds, and when
its program exits. When a pane starts again after a restart, or its program outlives
a daemon crash, that output is kept above a line marking the restart. Closing the pane deletes the
file. `[advanced] saved_output_lines` sets how many lines are kept; `0`
saves nothing and deletes what was saved.

During a clean upgrade, the old daemon leaves a private copy of the current
screen in the runtime folder for the new daemon. The new daemon removes it on
recovery and restores the screen before reading new output from the keeper.
This needs both daemons to support screen handoff and `saved_output_lines`
to cover the screen. After a crash or without a matching screen, Termada
asks the program to redraw by briefly changing its width.

A pane made while no window shows it, as by a script, starts at
`[server]` `headless_cols` by `headless_rows` (80 by 24 by default) and
takes a window's size once one shows it. After the machine restarts,
agents resume their conversations one at a time,
`[session]` `startup_per_agent_delay_ms` apart (3000 by default).
With `resume_agents_on_restore = "on_demand"` they wait instead: press
Enter in a pane, or run `termada pane restart <pane>`, to resume its agent.
`"shell"` gives their panes a shell. `true` and `false` still work, for
`"auto"` (the default) and `"shell"`. `sleep_after_minutes` ends agents
idle that long until their chats are resumed or messaged; 0 (the default)
never does ([Sleeping chats](use.md)). A sleeping chat
stays asleep when the machine restarts.
`resume_programs_on_restore = false` stops programs from resuming
themselves ([Programs that say how they resume](agents.md#programs-that-say-how-they-resume)).

`[ui.sidebar.agents]` and `[ui.sidebar.spaces]` lay out the sidebar's
rows by hand. Each list in `rows` is a line; a line with
no value is left out, and `row_gap` blank lines follow each entry.

```toml
[ui.sidebar.agents]
rows = [
  ["state_icon", "workspace", "tab"],
  [{ token = "terminal_title_stripped", fg = "#89b4fa", bold = true }, "agent"],
]
[ui.sidebar.agents.rows_by_agent]
codex = [["state_icon", "agent", "state_text"]]

[ui.sidebar.spaces]
rows = [["state_icon", "workspace"], ["branch", "git_status"]]
```

Agent rows take `state_icon`, `state_text`, `machine`, `workspace`,
`tab`, `pane`, `agent`, `terminal_title` and `terminal_title_stripped`;
space rows take `state_icon`, `state_text`, `workspace`, `branch` and
`git_status`. A token's `fg`, `bold` and `dim` change only that token.
Agent layouts apply in the Recent and Attention orders, where each agent
has a row of its own; in the Projects order an agent keeps its one line
under its project. A `$name` token shows the value a plugin last reported under that name, with
`pane.report_metadata` for an agent row or `workspace.report_metadata` for
a space row, until its `ttl_ms` runs out.

A plugin can also set a view on the agents list with `agent.view.set`. In
the Attention and Recent orders the list then shows only the agents its
filter keeps, in its order, and the heading shows its label; the Projects
order is unchanged. `agent.view.clear` takes it off, and it goes too when
the plugin that set it is turned off or removed.

`[ui] tab_bar_right` lists what the tab row shows at its right end:

```toml
[ui]
tab_bar_right = [
  { type = "zoom" },
  { type = "hostname" },
  { type = "datetime", format = "%H:%M" },
  { type = "branch" },
  { type = "view", view = "my-plugin.count" },
  { type = "text", text = "prod" },
  { type = "command", command = "~/bin/status.sh", interval_seconds = 5, timeout_seconds = 2 },
]
tab_bar_right_separator = " · "
```

`zoom` shows `ZOOM` while a pane is zoomed. `branch` shows the
workspace's git branch, and `view` the first row of a
[plugin view](customize.md). `termada bar` edits this list. `hostname`, `datetime` and
`command` come from the machine whose tab shows, so a window reaching
another machine shows that machine's name, time and output. A command
runs through `sh -lc` in the focused pane's folder, with
`TERMADA_PANE_ID` and `TERMADA_WORKSPACE_ID` set, every
`interval_seconds` (5 unless set) and never twice at once; its last line
of output shows, colours removed, and nothing shows after it fails,
prints nothing, or runs past `timeout_seconds` (2 unless set). The
separator, a space unless set, goes only between entries that have a
value, and the whole area gives way when the tabs need the row.

`[ui] pane_scrollbars = true` keeps a column down each pane's right edge
for a scrollbar, its thumb showing where the view is in the history.
Click the bar to jump there, drag the thumb, or turn the wheel over it.
A program on the alternate screen, such as an editor, has no history and
gets the column back.

`[ui] pane_borders` draws lines between split panes (`"auto"`, the
default), a box around every pane (`"always"`), or nothing (`"off"`).
`pane_gaps = true` boxes split panes apart, a blank cell between the
boxes; `pane_outer_borders = false` drops the lines
along the outer edges, leaving lines between split panes and a lone pane
bare.

`[ui] host_cursor` shows the focused pane's cursor as the terminal's own
(`"native"`) or as a steady block drawn in its cell (`"drawn"`), the
terminal's cursor hidden there for input methods; `"auto"`, the default,
draws it under WSL, where the terminal's own jumps about while output
streams. `redraw_on_focus_gained = false` stops the window drawing every
cell again when its terminal window comes back into focus. `[ui] accent`
colours highlights where `[theme.custom]` sets no `accent`.

The sidebar is `[ui] sidebar_width` wide, and dragging its edge stays
between `sidebar_min_width` (18 by default) and `sidebar_max_width` (by
default half the screen or 36, whichever is wider). `sidebar_start_collapsed
= true` starts a window that remembers no sidebar with it hidden. Hidden,
it leaves the two-line header with the workspace switcher
(`sidebar_collapsed_mode = "compact"`, the default), or nothing, the panes
and tab line taking the whole width (`"hidden"`).

`[ui.toast] delivery` says how a notification shows. `"terminal"`, the
default, asks the terminal for a desktop notification, with the sequence
it knows: kitty's, iTerm2's, or the one most others show, passed through
tmux when the window runs in it (tmux needs `allow-passthrough on`).
`"system"` uses the notifier of the machine the window runs on:
`notify-send` on Linux and `terminal-notifier` on macOS, where clicking it
shows the pane, or AppleScript, and a toast on Windows; over ssh, or
without a notifier, it falls back to the terminal's. `"status"` puts it on
the status line, and `"off"` shows none.

Each notification waits a second and is dropped if it is no longer so, as
when an agent that finished takes its next queued message at once;
`delay_seconds` waits longer.

A notification plays one of Termada's chimes: one for an agent that
finished, another for one that needs you. `[ui.sound]` `path` plays an mp3
or wav file instead, with `done_path` for an agent that finished and
`request_path` for one that needs you; a relative path is from the config
file's folder. `chimes = false` rings the terminal's bell instead of the
chimes. Sounds play on the machine the window runs on, with `afplay` on
macOS, PowerShell on Windows, and on Linux the first of `pw-play`,
`paplay`, `aplay` and `ffplay` for a wav file and of `mpg123`, `ffplay`,
`pw-play` and `paplay` for an mp3; one still playing after 15 seconds is
stopped. A window reached over ssh rings the bell. `[ui.sound.agents]`
sets one agent, by name, to `"on"`, `"off"` or `"default"` (as `enabled`
says).

`[ui.toast] command` is a shell command the daemon runs for each
notification, whether a window is open or not, so it can reach your
phone. It runs after `command_after_seconds` (at least a second), only if
what it says is still so, and not in quiet hours or for a muted workspace.
`TERMADA_TITLE`, `TERMADA_BODY`, `TERMADA_KIND` (`needs_you`, `finished` or
`exited`), `TERMADA_PANE` and `TERMADA_WORKSPACE` hold the notification,
and a command still running after 15 seconds is stopped. To be told on
your phone when an agent still waits after five minutes:

```toml
[ui.toast]
command_after_seconds = 300
# ntfy
command = 'curl -s -H "Title: $TERMADA_TITLE" -d "$TERMADA_BODY" https://ntfy.sh/your-topic'
# Pushover
# command = 'curl -s --form-string token=APP_TOKEN --form-string user=USER_KEY --form-string "title=$TERMADA_TITLE" --form-string "message=$TERMADA_BODY" https://api.pushover.net/1/messages.json'
# Slack, with an incoming webhook
# command = 'jq -n --arg t "$TERMADA_TITLE: $TERMADA_BODY" "{text: \$t}" | curl -s -H "Content-Type: application/json" -d @- https://hooks.slack.com/services/...'
```

Over ssh, Termada asks for a keepalive every 15 seconds, so a dropped
connection shows within a minute, unless your ssh config sets
`ServerAliveInterval` itself; `[remote] manage_ssh_config = false` leaves
ssh to your config alone.

Keys Termada does not know are listed once as warnings and otherwise
ignored. A key you set wins over a default on the same key; an action
left with no key that way is named in the warnings too, with the setting
that gives it one back.

Every open window loads the file again within 2 seconds of a change, without
a word unless the file has a problem: a file that does not load keeps the
settings already in use and says why on the bottom line. `prefix R`, or
**Load it again** in Settings' File section, reloads it by hand. `[ui]
reload_on_change = false`, in Settings' General section, stops the
automatic reload.

A `[[keys.command]]` runs its `command` through the shell on its `key`,
with `TERMADA_PANE_ID` and `TERMADA_WORKSPACE_ID` naming the focused pane
and its workspace. `type = "shell"`, the default, runs it in the
background; `"pane"` in a pane beside the focused one; and `"popup"` in a
pane floating over the tab's panes, centred and boxed, `width` and
`height` wide and high: a number of cells or a share such as `"80%"`,
half the panes' by default. A `pane` or `popup` closes when its program
exits; a click elsewhere leaves a popup open over the panes.

A repository's actions, such as its dev server or tests, go under
`[projects."<folder>"]`, by its main checkout's folder, and serve every
worktree of it too:

```toml
[[projects."~/code/app".actions]]
name = "web"
command = "npm run dev -- --port $TERMADA_PORT"
```

The command palette offers each as "Run: web" while the project shows,
and the project's menu lists them under **Run**. An action takes `type`,
`width` and `height` as a custom command does, and runs in a pane beside
the focused one by default, in the project's folder, with
`TERMADA_ROOT_PATH` set to the main checkout and `TERMADA_PORT` to the
first of ten ports kept for that folder, between 30000 and 39999, so the
same server in two worktrees does not take the same port. The setup
command gets the same two variables. Actions show only for projects on
the machine the window runs on.

```toml
[keys]
prefix = "ctrl+a"
split_vertical = ["prefix+|"]

[[keys.command]]
key = "prefix+alt+g"
type = "popup"
command = "lazygit"
width = "80%"
height = "80%"

[ui]
tab_bar_position = "bottom"
confirm_close = false

[ui.toast]
quiet_hours = "22:00-07:00"
```
