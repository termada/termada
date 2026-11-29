# Plugins

A plugin adds commands to Termada: actions you run from the palette, a
key, or a menu; hooks that run when something happens; panes of its own;
and handlers for links clicked in a pane.
Plugins run as you, with your files and your accounts, like any program
you install, so read what one runs before you install it. The install
preview below shows you exactly that.

## Installing

In the window, open the palette (`prefix+:`) and choose **Plugins**. The
page lists the focused machine's plugins and whether each is on, has
failed, or is linked from a folder. Open one to turn it off or on, update
it, read its log, open a shell in its config folder, or remove it. Its
page also shows its version, where it came from, any warnings, and its
last failure. **Browse plugins on GitHub** lists the plugins published
under the `termada-plugin` topic, most starred first.
Choosing one opens the install in a pane over the tab.

From the command line:

```sh
termada plugin install owner/repo          # or owner/repo/folder, a git URL, or a local repository
termada plugin install owner/repo --ref v2 # a branch, tag or commit
termada plugin update                      # every installed plugin, or name them
termada plugin uninstall <id>              # its config folder stays
termada plugin list
termada plugin disable <id>                # and enable
termada plugin log --plugin <id>           # newest first; --json for the API's answer
termada plugin config-dir <id>
```

An install fetches the plugin, then lists every command it would run and
asks before it builds or registers anything. An update lists only the
commands that changed and asks only if one did. Ctrl+C removes whatever
was made. `--yes` skips the question, for scripts.

## Writing one

```sh
termada plugin new hello
```

This makes a `hello` folder with a manifest, an action and a pane script
(`.sh`, or `.cmd` on Windows), and a README, then links it. Its action shows in the palette as
"hello: say hello". `termada plugin link <folder>` links any folder with a
manifest, and `unlink` takes it out. A linked plugin is edited where it
is, and Termada reads its manifest again when the daemon starts.

The manifest is `termada-plugin.toml`:

```toml
id = "hello"
name = "hello"
version = "0.1.0"
description = "What hello does, in a sentence."
min_termada_version = "0.1.0"
platforms = ["linux", "macos"]   # left out: any

[[build]]                        # run at install and update, in the folder
command = ["cargo", "build", "--release"]

[[startup]]                      # run each time the daemon starts
command = ["sh", "start.sh"]

[[actions]]
id = "hello"
title = "hello: say hello"
contexts = ["global", "pane"]
command = ["sh", "action.sh"]

[[events]]
on = "turn.finished"
command = ["sh", "finished.sh"]

[[panes]]
id = "main"
title = "hello"
placement = "popup"              # overlay (the default), popup, split, tab or zoomed
width = "80%"                    # a popup's size: cells, or a share
command = ["sh", "pane.sh"]

[[link_handlers]]
id = "tickets"
title = "Open the ticket"
pattern = "^https://tickets\\.example\\.com/"
action = "hello"
```

Every command is a list: the program, then its arguments, run in the
plugin's folder without a shell. Any entry can take `platforms` to run only
on those systems.

**Actions.** `contexts` says where an action is offered: `global`,
`workspace`, `tab` and `pane` in the palette, `pane` also in a pane's
menu, and `selection` for selected text. A key runs one with
`[[keys.command]]`, `type = "plugin_action"`, and `command` set to the
action's id, or to `plugin.action` when two plugins share it.
`termada plugin action invoke <action> --plugin <id>` runs one from a
script.

**Event hooks** run on `workspace.created`, `.updated`, `.closed`,
`.renamed`, `.moved`, `.reordered` and `.focused`; `worktree.created`,
`.opened` and `.removed`; `tab.created`, `.closed`, `.renamed`, `.moved` and
`.focused`; `pane.created`, `.closed`, `.focused`, `.moved`, `.exited`,
`.agent_detected` and `.agent_status_changed`; `turn.finished`;
`request.asked` and `.answered`; `comment.added`, `.updated` and
`.deleted`; and `machine.connected` and `.lost`.

**Panes** open with `termada plugin pane open --plugin <id> --entrypoint
<pane>`, titled with the pane's `title`.

**Link handlers.** When you ctrl+click (or cmd+click) a link or a word in
a pane, the first handler whose `pattern`, a regular expression, matches
it runs its `action`. When none matches, a link opens as it would without
plugins.

### Views

`[[views]]` are commands that print what a window draws, one JSON object per
line. [Customizing](customize.md) covers the format and where to place them.

### What a command gets

Each command runs with these variables:

- `TERMADA_BIN_PATH`: the `termada` program, to call back in.
- `TERMADA_API_SOCKET`: the API's socket (see [API methods](api.md)).
- `TERMADA_PLUGIN_ID`, `TERMADA_PLUGIN_ROOT`: the plugin and its folder.
- `TERMADA_PLUGIN_CONFIG_DIR`, `TERMADA_PLUGIN_STATE_DIR`: folders kept
  for it across updates. An uninstall leaves the config folder.
- `TERMADA_PLUGIN_CONTEXT_JSON`: where it was started from: the
  workspace, tab and pane, their folders and agent, and any selected text.
- `TERMADA_WORKSPACE_ID`, `TERMADA_TAB_ID`, `TERMADA_PANE_ID`.
- An action gets `TERMADA_PLUGIN_ACTION_ID`. A hook gets
  `TERMADA_PLUGIN_EVENT` and `TERMADA_PLUGIN_EVENT_JSON`. A pane gets
  `TERMADA_PLUGIN_ENTRYPOINT_ID`. A link handler gets
  `TERMADA_PLUGIN_CLICKED_URL` and `TERMADA_PLUGIN_LINK_HANDLER_ID`.

### Own panes only

A plugin acts on every pane, as you would. One that only needs its own
panes can say so in its manifest:

```toml
[permissions]
panes = "own"
```

Then its commands, and the programs they start, may act only on the panes
the plugin opened: those it splits off or opens in new tabs, its panes,
and the panes opened from those. They can still read every pane and open
new ones. Typing into, closing, moving or renaming any other pane fails
with `out_of_scope`. So does anything that changes the whole machine, such
as pairing, plugins, or the archive, and running another plugin's
action. This guards against mistakes, not hostile code: a plugin runs as
you, and the install preview is still what you check before installing.

### Logs and limits

At most 32 plugin commands run at once. Each command's output is kept up
to 64 KiB, with its exit status and times. The last 200 commands per
plugin are kept, so the log survives a restart. When a command fails, a
notification names the plugin and the first line of why. The Plugins
page then shows that failure until the plugin is installed again.

## Publishing

Push the folder to GitHub with the topic `termada-plugin`, so Browse lists
it. Then anyone can install it with
`termada plugin install you/your-plugin`.

## The API

Plugins, scripts and agents can send any method with
`termada api METHOD '{json}'`, or as a JSON line on `TERMADA_API_SOCKET`.
[API methods](api.md) lists every method and its parameters.
`termada api schema --json` prints the full schema.

Review is part of the API. `review.diff`, `review.file` and
`review.pull_request` read what the review panel shows. `comment.add`,
`comment.list`, `comment.edit`, `comment.delete` and `comment.send` work with
the comments queued for an agent, and the `comment.added`, `.updated` and
`.deleted` events follow each one until the agent has it. `turn.restore_plan` says what restoring a turn would
change, `turn.restore` does it, and `turn.restore_undo` brings the files back.
