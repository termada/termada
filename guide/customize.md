# Customizing Termada

Termada's config folder is yours. Your files override the defaults, deleting
one puts the default back, and edits apply while Termada runs. `termada
customize` makes the folder, prints where it is, and puts this guide in it as
`AGENTS.md` so an agent working there can read it.

| Path | What it does |
| --- | --- |
| `config.toml` | Settings and keys. `termada config list` shows them all. |
| `themes/<name>.toml` | One-file themes. |
| `layout.toml` | How plugin views are arranged around the panes, and named layouts. |
| `plugins/` | Each plugin's own config. |
| `hooks/<event>.d/` | Executable files run on that event, in name order. |
| `roles/<name>.md` | Instructions for `termada agent spawn --role <name>`. |

## Change the tab bar

```sh
termada bar list
termada bar put branch --before clock
termada bar put my-plugin.count
termada bar remove clock
termada bar reset
```

The tab bar starts hidden. Show it from the menu, or bind `toggle_tab_bar`.

## Draw something

A plugin view is any program that prints one JSON object per line. Each line
replaces what the view shows.

```toml
# termada-plugin.toml
[[views]]
id = "board"
every = 5        # seconds before a command that exited runs again
command = ["sh", "board.sh"]
```

```json
{"title": "Needs me", "rows": [[{"text": "blocked", "tone": "warn", "bold": true}, "api"]]}
```

A row is a string or a list of spans. A span is a string or an object with
`text`, `tone` (`plain`, `muted`, `accent`, `good`, `warn`, `bad`), `bold`, and
`action`, the id of one of the plugin's actions to run when it is clicked.

Read Termada's state with `termada agent list --json`, `termada turn list
--json` and `termada events`.

## Place it

```toml
# layout.toml
sidebar = "my-plugin.board"    # draw it in the sidebar's place

[[dock]]
view = "my-plugin.board"
side = "right"                 # left, right, top or bottom
size = 32                      # columns, or rows at the top or bottom
min_width = 120                # only in windows at least this wide
```

`tabs` and `status` take a view the same way. `tabs` replaces the tab bar with
the view's first row. `status` keeps it on a row of its own; prompts and modes
still show over the panes' last row.

`arrange` lays out rows, columns and stacks. `main` is Termada's sidebar, tabs
and panes, and appears exactly once. `:N` is a size in columns inside `columns`
and rows inside `rows`; regions without one share what is left. A layout that
would leave the panes under 40 columns or 10 rows is skipped.

```toml
arrange = "columns(my-plugin.nav:28, rows(main, my-plugin.log:8), stack(my-plugin.prs, my-plugin.tests):40)"
```

A stack shows one view at a time, with a row of names to click.

Name more layouts below the default one. One with `min_width` applies by itself
in windows at least that wide:

```toml
[[layout]]
name = "review"
min_width = 160
status = "my-plugin.status"
arrange = "columns(main, my-plugin.prs:48)"
```

`prefix shift a` switches to the next layout and `prefix shift z` goes back to
Termada's own window. From a shell:

```sh
termada layout list
termada layout use review
termada layout auto     # let the window's width choose
termada layout reset
```

The choice is kept per machine and survives restarts. If `layout.toml` is
broken, Termada keeps the last good layout and writes the reason to
`layout.toml.error`.

## Hooks

`hooks/turn.finished.d/notify` runs when a turn finishes. It gets
`TERMADA_EVENT` and `TERMADA_EVENT_JSON`. Event names are the ones plugins use,
listed in the plugin guide.

## Check your work

```sh
termada plugin check ./my-plugin   # reads the manifest and runs each view once
termada shot                       # prints what the window shows
```
