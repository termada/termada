# Panes, tabs, and windows

```sh
termada                      # start the daemon if needed and attach
termada doctor               # check the daemon, sockets, and agents
termada connect              # connect every agent here to Termada
```

A full-screen program, such as an editor, has one size across all devices.
You can watch from your phone without shrinking the desktop. Type on the
phone and the program fits its screen. Return to the larger window, reconnect there or dismiss a
popup there and the program fits the desktop again. If a window is wider
but shorter, type there to take control. When the controlling window leaves,
Termada prefers the widest window that can show the whole screen. If none
can, it uses the widest one left. A pinned size takes precedence.

A chat wraps inside each narrower window instead, so typing on your phone
keeps the desktop wide. When the wide window leaves, the chat keeps its width
until you type in a narrower one. It wraps beside the side panel the same way,
so opening the panel doesn't make the agent draw the chat again.

| Keys | Action |
| --- | --- |
| `prefix a` | New chat: recent folders, each project once, and where it runs |
| `prefix Enter` | new pane: a shell beside this one, along its longer side |
| `prefix v` / `prefix -` | split side by side / stacked |
| `prefix h j k l` | move between panes |
| `prefix c`, `prefix n` / `p` | new tab, next / previous tab |
| `prefix ↑` / `↓` | previous / next chat, in the sidebar's order, across projects |
| `prefix Shift+↑` / `↓` | previous / next project |
| `prefix N`, `prefix w` | new project, project list |
| `prefix G` | new git worktree of this project's repository |
| `prefix m`, `prefix M` | move the pane to a new tab, or pick where |
| `prefix i` | the bell's list: chats at risk, lost machines, and agents to connect or update |
| `prefix o` | next session that needs you |
| `prefix g` | the sidebar's keys: ↑↓ step from chat to chat, Tab / Shift+Tab to the next / previous section or project, Enter opens, Space folds, `/` searches, Esc goes back |
| `prefix /` | search the sidebar's agents: type to narrow, arrows to move, Enter to open, Esc to clear |
| `prefix :` | command palette, one search for everything: your chats (Enter opens one), projects, and every action by name |
| `prefix [`, `prefix e` | copy mode, the pane's history in your editor |
| `prefix s` | settings: every setting and key, changed in place |
| `prefix ?` | keys: find any action's keys and change them |
| `prefix u` | undo the last archive, delete, unpin, or snooze (for 5 seconds) |
| `prefix q` | detach (everything keeps running) |

### Panes in one key

Panes also work with one modifier, the way a tiling window manager does:
Alt on Linux, where the desktop keeps Super, and cmd on a Mac.

| Alt | cmd | Action |
| --- | --- | --- |
| `N` | `N` | New chat |
| `[` / `]` | `↑` / `↓` | previous / next chat, in the sidebar's order |
| `Enter` | `↩`, `D`, `⇧D` | new pane (longer side), side by side, stacked |
| arrows | `⌥` arrows | move between panes |
| `Shift` arrows | `⇧` arrows | swap with the pane that way |
| `-` / `=` | `⌃` arrows | narrower / wider; with Shift, shorter / taller |
| `J` | `J` | flip the split: side by side to stacked and back |
| `A` | `A` | new pane running a shell, an agent, or an agent moved here |
| `F` | `⇧↩` | zoom the pane, or show the whole tab again |
| `W` | `W` | close the pane; a chat only leaves the screen and keeps running, in the sidebar, and **End chat** in its menu ends it |
| `1`–`9` | `1`–`9` | go to a tab |

A new pane opens a shell in the same folder at once. In a split, each
pane has a name row with its agent's state, the focused pane's name and
the lines along its edges are in the accent colour, and the other panes
are dimmed where the terminal shows faint text (mosh does not).
`ui.pane_borders = "always"` draws a box around every pane instead.

Ghostty keeps cmd keys for itself, and on Linux Alt with a digit for its
tabs. `termada setup ghostty` shows the lines that let them through to
Termada, and make each new Ghostty tab open Termada, and adds them after
a yes; run it again after an update or a change to `[keys]`, and it
brings those lines up to date. On a Mac, Alt keys reach Termada only
with `macos-option-as-alt` set in Ghostty. Any key can be changed in
Settings (`prefix s`), with `termada config`, or in `[keys]`
([Config](config.md#changing-settings)).

Each chat is its own screen, opened from the sidebar, and there is no
tab line. The sidebar lists a chat by the name you gave it, else the name
Termada gave it ([Chat names](agents.md#chat-names)), else the first words
of its first prompt. **Show tabs** in the sidebar's menu, or "Show or hide tabs" in
the command palette, brings the tab line back for this window; a new
window takes the last one's choice. While tabs are hidden, a screen with
no agent, such as a shell, gets a row under its project, named for its
tab when the tab has a name.

Closing a chat takes it off the screen and leaves it running: one
beside others moves to a screen of its own, and, while tabs are hidden,
one alone gives way to another screen of its project, else the next chat
in the sidebar. **End chat** in a chat's menu stops it. To see
two chats side by side, choose **Open beside** in a chat's menu in the
sidebar, or drag its row onto the screen.

A tab you name keeps its name; a tab nobody named shows the title of the first
agent in it instead.
Right-click a pane, tab, or project for its menu; drag tabs and sessions to
move them. **Rename project…** is on a chat's menu too, and `prefix W`
renames the project shown; an empty name gives it back its folder's. Archive, unpin, and snooze show Undo on the status line for five
seconds; press `prefix u` or click it. An archive waits those five seconds
before its pane closes. A paste goes into whatever text field is open (the
palette, a rename, a comment, a search), never to the pane behind it.

Drag over text in any pane to select and copy it, agents included; a
click that does not move still goes to the program. A double-click
selects a word, and `ctrl+insert` copies the selection again (a desktop
whose `super+c` sends it needs Ghostty to let it through:
`keybind = performable:control+insert=copy_to_clipboard`). Copies go
straight to the clipboard with `pbcopy`, `wl-copy`, or `xclip`, and a
small box at the bottom says what was copied. Under ssh or mosh, or with
no such tool, the terminal takes the copy (OSC 52) and shows its own
notice, if it has one. `ui.copy_on_select = false` copies on `ctrl+c`
instead.

An agent's menu also has **Fork**, which continues a copy of its
conversation in a new tab beside it (Claude and Codex, once the agent has
reported its conversation), and **Start fresh like this**, which starts
the same agent new in the same folder. Forks are listed under the session
they came from. From a script: `termada pane fork <pane>` and `termada pane
fresh <pane>`.

`termada pane restart <pane>` starts a pane's program again in place, and
an agent resumes its own conversation, for example after updating the
agent. It starts with the environment it ran with, so its config folder,
API settings and `PATH` hold. macOS keeps a program's environment
private, so there an agent starts again from the daemon's environment,
in the account folder (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`) its
conversation lies in. `termada pane restart --idle` does it for
every agent that is not busy. A busy agent is left alone, and so is one
whose conversation a restart would lose: one not saving it, or one whose
conversation is not where it would resume it; the command says why. An
agent starts fresh when it has no conversation to resume, or when another
pane already runs it: of two panes on one conversation, the one with the
lower ID keeps it.

`termada pane sleep <pane>` ends an idle agent to free its memory. The chat
keeps its place, its tab and its last screen, and its row reads **Asleep**.
Enter in the pane, `termada pane restart <pane>` or a message to it resumes
the conversation with the environment it ran with. Set
`[session] sleep_after_minutes` to let Termada do it for agents idle that
long whose chats no window shows; it is off (0) by default. An agent stays
awake, and the command says why, while it is busy or asking something, text
in its box is not sent, a message is on its way, a command it started still
runs, it set a timer (as Claude Code reports), or its saved conversation
cannot be found. Termada also leaves alone one that watches a pull request.

Panes never inherit the markers of the session Termada was started from,
so a Claude Code started in one always saves its conversation. If one
says "Transcript saving is off" anyway, its row reads **⚠ not saving**
and the sidebar shows **⚠ N not saving**. Click it, pick **Save the
conversations agents aren't saving** in the command palette, or run
`termada pane save <pane>` (`--all` for every one). Termada turns saving
on in that agent's own Claude Code settings, waits until it is idle with
nothing typed, has it compact its conversation (`/compact`), which saves
it as a summary, checks the transcript, and starts it again on it; then
it takes the setting back.

## New chat

**New chat** (`prefix a`, or the sidebar's **+**, on a phone in its
switcher) fills the main area beside the sidebar. **Recent** comes
first: the five folders agents last worked in, on any machine, newest
first, with the machine and how long ago. Then it lists each project
once, however many machines it is on, then each machine's home folder
under **Start somewhere else**; typing narrows them all at once, by
project, folder, or machine name. A project on several machines names
them on its row, the one it starts on first (`worker · laptop`, or
`worker+1` where the row is narrow). Enter on a project starts the chat
on the machine of the project you are looking at, when it is on it, else
where an agent last worked in it; the machine chip names it. The
**+** on a machine's row in the sidebar opens New chat on that machine,
and the **+** on a project starts a chat there straight away.

Enter starts the chat at the highlighted row: in a project, in a
machine's **projects folder**, or in a folder. A machine's projects
folder is the one under its home holding most of its projects, else the
first of `~/code`, `~/projects`, `~/src`, `~/dev` and `~/Developer` it
has, else its home folder. **+ New project** under it asks a name, makes
that folder there with a git repository in it, and starts the chat in
it. `→` or Tab (or a click on a
row's `›`) lists the folders inside, on that machine, and `←` (or the `‹ ..`
row) goes back up, with the folder you left still highlighted; above the
home folder it goes back to the machines. A folder that is a git
repository shows its branch and how long ago its git state changed; a
folder that can't be read says why. **Start here** starts the chat
in the folder listed. One click highlights a row and a second click on it
acts as Enter. Type a folder starting with `/` or `~` to go straight to
it, on the machine of the row highlighted when you started typing. The
part after the last `/` finds folders by any part of their name, best
first: the same name, then names starting with it, then a word in the
name, then anywhere, then its letters in order; folders whose names
start with a dot show once you type the dot. Tab completes it as a shell
does: the one folder starting with it, else the start those folders
share, else the highlighted folder. A
folder that is missing is made first, and one that is already a project
opens that project. A folder that becomes a project asks its name first;
Enter on an empty name keeps the folder's (**Name new projects** in
Settings turns the question off). Each folder is one project, however its
path is written: opening it again adds a chat there. To keep two projects
on one folder, give the second another name. Paste a git URL instead and Enter clones it into
that machine's projects folder and starts
the chat in the clone; `→` or Tab on the clone asks for another folder
to clone into. Git never asks for a password there; a clone that needs
credentials git cannot find fails with git's message, and New chat opens
again with the URL still typed. **Add
project…** in the palette opens it with `~/` typed.

With room, the right side says where the highlighted row starts a chat:
the machine and how its connection stands, the folder, its branch, the
chats already there, and what Enter does. The line above the keys says
what Enter does at any size. Under the search, three chips show what
starts: the agent a chat runs (each window keeps the last one picked),
the machine it starts on, and, while a project is highlighted, its
checkout. An agent missing on that machine makes the line above the keys
say so: Enter installs it there first (see
[Installing and updating agents](agents.md#installing-and-updating-agents)),
then starts the chat. The checkout says whether the chat works in the
project's folder or in a new git worktree of it, on a branch of its own
in the `[worktrees]` folder, so it cannot step on the project's other
chats; Ctrl-T or a click changes it, and it stays as last picked. A
click on the machine chip opens the machine chooser, as Ctrl-O does. **+ Add a machine** pairs another machine (see
[Add a machine](machines.md#add-a-machine)).

Ctrl-A or a click on the agent chip opens the agents of the
highlighted row's machine; typing finds one by name. The agents your
chats run come first, under **Recent**, then the others **Installed**
there, each with its version and whether a newer one is out, then those
**Termada installs**, each saying what would install it, or why it
cannot, such as npm missing on that machine. Enter on one picks it and
starts the chat, installing the agent first when it is missing; one
Termada cannot install stays unpicked, and the reason shows below.
→ on an agent lists every machine with where that agent stands there:
ready and its version, a newer version out, installing, what would
install it, or why Termada cannot. Enter starts the chat with it on the
highlighted machine, as **Run on** does; `i` installs it there and `u`
updates it, without starting a chat. An install that failed keeps its
reason in the machine's row until one works, and `i` tries again.

Ctrl-O opens **Run on**, the machines a chat from the highlighted row
can start on; typing finds a machine by name. For a project, the
machines that hold it come first, each with its folder there; Enter on
one of the **Other machines** clones the project there from its git
remote, then starts the chat in the copy. Each machine says how it is
connected, and one without the agent says whether Enter installs it. On
a folder, the machine chosen is where typed folders and clones go, and
the folder typed is listed again there. Esc goes back to the list as it
was. A project's menu in the sidebar also offers **New chat on ›** each
machine.

## Windows

Each Termada window remembers what it shows: its machine, project, chat,
and pane. When a window closes it prints the line that brings it back,
as coding agents print theirs:

```
Resume this window with:
termada --resume k3j9x2ab
```

A plain `termada` later offers it back too. The list holds the windows nothing shows now, newest first, with
their project, machine, and when they were last shown: Enter opens one,
`n` opens a new window, `x` forgets one. With none to offer, `termada`
opens a new window on the machine used last; `--remote` and `--local`
always open a new window. **Quit and forget this window**, in the palette
or the menu, closes it for good. Windows not shown for 14 days are
forgotten.

A window closed any other way, by closing its terminal or restarting the
computer, still counts as showing, so it can come back by itself:

- A terminal that restores its windows, such as Ghostty on macOS, reopens
  each one in its view's folder. With this line in the shell's start
  file, each restored window shows what it showed:

  ```sh
  eval "$(termada shell-init zsh)"      # ~/.zshrc; bash: ~/.bashrc
  termada shell-init fish | source      # ~/.config/fish/config.fish
  ```

- `termada restore` reopens every window that was showing, one terminal
  window each, with `[client] terminal_command` followed by `termada
  attach --view <id>`. The default is `ghostty -e`, or `open -na
  Ghostty.app --args -e` on macOS; a string is split on spaces, and a list
  keeps a path with spaces whole:

  ```toml
  [client]
  terminal_command = "kitty -e"
  ```

`termada --resume <id>` (or `termada attach --view <id>`) opens one
window by its ID, the name of its folder under Termada's state folder (`views/<id>`). A window shown
somewhere else is not opened twice; the list comes up with it marked.

A window that starts while one of its machines cannot be reached shows
that machine's projects and panes as it last saw them, drawn faint,
until the machine answers. Each window keeps at most 2 MB of them.

## Worktrees

```sh
termada worktree new --branch fix-login       # check out and open as a project
termada worktree list --workspace <workspace>
termada worktree open fix-login               # an existing checkout, by branch or folder
termada worktree remove <workspace>           # close it, then remove the checkout
```

Each command works on the repository of the current folder, or of the
project given with `--workspace`. A new worktree goes in `<directory>/<repository>/<branch>`, where the
directory is `[worktrees] directory` in the config (default
`~/.termada/worktrees`), and opens as a project named for the branch.
Without `--branch`, it gets a generated `worktree/…` name.

A fresh checkout lacks the files git ignores, such as `.env`, so a new
worktree gets copies of the main checkout's ignored files that match
`.worktreeinclude` at the repository's root, one `.gitignore` pattern a
line, else `[worktrees] copy` (default `[".env*"]`). A file that is not
ignored is never copied, a file already there is kept, and links are
not followed. The status line says how many it copied.

A repository can have a setup command, such as installing its
dependencies, that runs in each new worktree before it opens:

```toml
[projects."~/code/app"]
setup = "npm ci"
```

The key is the main checkout's folder. The command runs with `sh -c` in
the new worktree, with `TERMADA_ROOT_PATH` set to the main checkout, and
what it prints goes to `termada-setup.log` in the worktree's git folder.
When it fails, the worktree does not open and no agent starts there; the
status line says how it ended, its last line, and where the log is. The
checkout stays, to be fixed and opened with `termada worktree open`, or
removed. `remove` keeps
the branch, and refuses a checkout with changes unless given `--force`.
In the client, `prefix G` asks for a branch, and the project menu has
**New worktree** and, for a worktree, **Remove worktree**.
