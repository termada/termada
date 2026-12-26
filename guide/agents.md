# Agents, requests, and turns

## The sidebar

The sidebar has two tabs over the same chats: **Inbox**, by what they need
from you, and **Projects**, by where they run. In the Inbox a chat is a small
card: its project with its state on the right, and its machine when most of
your chats are on another; its title under that; then its branch and open pull
request, when it is in a worktree or has one. The state is an icon with a word
while the chat needs you, failed, or finished and you have not looked, an icon
with how long while it works, and its age otherwise. Colours: amber waits for approval, blue
for an answer, violet for a plan, red failed, teal working, green done,
grey idle. An agent whose turn ended while its subagents still run is
not done, since they report back and it goes on: it stays Working
(`3 subagents`), and its turn counts as finished, with its alert, once
they end. Shells it left running, which Claude Code counts in its
footer, do not hold it back, since a dev server may run for good: it is
Done with its alert, and the row says what still runs (`Done · 2
shells`); a day later it rests as Background (`2 shells`). Auto-archive
leaves an agent with either alone.

**Inbox** has five sections, newest change first in each:

- **Pinned**: the chats you keep at the top (the row menu's **Pin**).
- **Working**: running now. A turn that ended under two seconds ago stays
  here, so a pause between steps does not move the row.
- **Active**: your turn. Those that need you or failed come first, then those
  that finished or rest.
- **Snoozed**: one line each, which says when it wakes.
- **Settled**: one line each, put away until its agent does something new.

A click on a heading folds it, on a phone too; Snoozed and Settled start
folded. A chat that needs you or failed shows even in a folded section.

**Groups** keep the chats on one job together under one heading in the Inbox,
whatever their project, agent or machine. **Group** in a chat's row menu starts
one or puts the chat in one, and dragging it onto a group does too. Chats an
agent starts with `start_agent`, and forks, join the group of the chat they came
from; when that has none, both go in a new one named after it. A chat you take
out stays out.

In Active, groups come above single chats, one with a chat that needs you or
failed first, and a group keeps its running chats there while any of its chats
is your turn. A click on the heading folds the group, and it then shows its most
urgent state. The heading's own menu, a right-click or `⋯` on a phone, renames
the group and pins, settles, snoozes or ungroups all its chats. Snoozed and
settled chats are listed on their own and go back to the group when they wake.
`termada pane group <pane> <name>` puts a chat in a group from a shell. An
agent can run a group too: ask it to list, rename, settle, snooze or ungroup
one, or to start a chat in it. A machine on an older version cannot group its chats.

**Projects** lists each repository once, the one touched last first. Its chats
come under it, one line each, from its worktrees and its checkouts on other
machines too: pinned ones first, then those that need you or failed, then the
newest. A chat in a worktree has a branch mark, and one on another machine that
machine's name. A project shows five chats, working ones always, and **Show N
more** for the rest. Its settled chats fold to one line at its end, and snoozed
ones sit at the bottom of the list.

The arrow on a project's row folds it, except while a chat in it needs you.
Folded, it shows how many chats it hides and a dot in the colour of the most
urgent. When several machines are linked it also names its machine, in colour
while that machine is not answering. A checkout without chats has a row of its
own. A folder outside a repository is a project too, and its path shows only
when another project has the same name. With a filter or a search on, a project
shows only when it lists a chat or its name matches.

A worktree has no heading, so its chats' row menus have **Worktree**: start
another chat in it, copy its path, remove it or close it.

A chat is settled only when you say so: **Settle** in its row menu or the
command palette, or dragging it onto the Settled heading. It comes back by
itself when its agent works, asks you something, or fails, and **Unsettle**,
or dragging it onto the Active heading, brings it back by hand.

The window starts on Projects; `ui.agent_panel_sort = "priority"` starts it on
the Inbox. Under the tabs sit a search box and two
buttons. `prefix g` (cmd+p) puts the cursor in the list: ↑ and ↓ step from chat
to chat past the headings, Tab and Shift+Tab jump to the next and
previous section or, in Projects, project,
Enter opens a chat or folds a heading, and Esc goes back.
A click on the box, or `prefix /` from anywhere, starts a search: the list
narrows as you type, the arrows step from agent to agent, Enter opens
the one picked and clears the search, and Esc clears it. The filter
button shows every agent, only those that need you, or only those
working, each with its count; one machine when several are linked; and
one project, its worktrees with it. While it leaves something out it shows how many choices
do. **+** opens **New chat** (see [Panes, tabs, and
windows](use.md#new-chat)); each project's row has its own **+**, which
starts a chat there at once with the agent New chat last started. A linked
machine with no project has a row of its own in Projects, whose **+** opens New
chat on it. One that stopped answering has a row in both tabs that says so; a
click on its mark tries again. **Show or hide working agents** in the
command palette folds Working the same way, its heading keeping their
count, and `toggle_hide_working` in `[keys]` gives it a key; folds are
remembered. The sidebar's last line has **settings**,
**keys**, and **menu** (all commands, reload config, detach), and `«`
beside them, like `prefix b`, hides the sidebar: a two-line header
takes its place, with the project, its agents' states, and **switch**,
which shows the sidebar over the whole screen; its `»` brings the
sidebar back beside the panes. A tap on the header's tab name lists the
project's tabs. Windows under 110 columns (`ui.mobile_width_threshold`)
always show the header, so an agent keeps its full width. Drag
the sidebar's right edge to widen it, up to half the screen; the window
keeps that width, and a double-click on the edge goes back to
`ui.sidebar_width`. `prefix o` jumps to the next one that needs you. The bell
in the top-right corner, on a phone too, is for what the sidebar does not show:
a chat that could lose work, a machine that stopped answering, and agents to
connect or update. It is dim until something is wrong, then says how many. A
click or `prefix i` lists them. States come from the
agent's own hooks once it is connected, and otherwise from
detection rules that read the screen, marked `~` as a best guess. A
working agent with no output and no reports for 10 minutes says
`quiet 12m` in amber, so a hung agent stands out from a long build.

### Chat names

Termada names a chat from your first prompt. Until the name is ready,
you see the opening words of that prompt. You can choose the naming
agent in `[naming] model`. With `auto`, Termada uses Claude Code with
Haiku if available, otherwise Codex. Both run in an empty folder without
saving a conversation. Claude Code runs with tools disabled and Codex
runs in read-only mode.

Termada uses your own names as examples. You can add rules in your words
with `[naming] instructions`.

```toml
[naming]
model = "claude:haiku"   # or auto, off, codex, codex:<model>
instructions = "two or three words; client name first"
```

Termada accepts only a short, plain-text title. If the title contains
markup or the agent gives no usable name, Termada tries twice more.
If all attempts fail, the chat keeps the first words of your prompt
and the daemon logs the reason.

Termada leaves a named chat alone. A name you give a chat always
stands, even if the agent is still working on a title.

## Connecting agents

```sh
termada connect              # every agent found on this machine
termada connect codex        # one agent
termada connect --dry-run    # what would change; changes nothing
termada disconnect codex     # take it out again (--all for every one)
```

You rarely need these. When Termada finds an agent on a machine that is
not connected, or was connected by an older Termada, the bell offers to
connect it: **Connect all** (Enter) connects every agent it lists, and
**Not now** (`x`) stops offering those agents on that machine.

Goose, Crush, Ollama (`ollama run`), Command Code, Swival, DeepSeek
Harness, Amp, Cline, Kiro CLI, Maki, and Muse Code have no connector: Termada
reads their state from the screen.
Empryo is recognized by name and shows a state only if it reports one.
After a restart, Crush and Command Code reopen their latest conversation in
the pane's folder, unless another pane runs the same agent there. The others
start anew, since Termada cannot tell which conversation they were on.

### Agents that report their own status

A program can tell Termada what it is doing with OSC 7501, with no hooks or
detection rules. One line makes any script an agent:

```sh
printf '\033]7501;state=blocked:app=my-agent\033\\'
```

`state` is `idle`, `working`, `done`, `blocked`, `error`, or `clear` to stop
reporting. `app` names the program and `msg` is a base64 message. When an
agent is also connected through hooks, its hooks win.

### Programs that say how they resume

A program can tell Termada how to start it again after the machine
restarts, with OSC 7577, the Program Resume Protocol. Each pane's first
process gets a new random `OSC7577_TOKEN`, and a report counts only with a
hash over it, so text shown in a pane or sent from another machine cannot
make one. After a restart, the pane's shell runs the command the program
reported last, in the folder it named. A program's own command wins over
the resume Termada knows for an agent. A program that ends on its own or
sends `clear=1` is not resumed, and closing its pane forgets it. Termada
gives no token on Windows or when it runs as root.

## Installing and updating agents

Termada installs and updates the agents themselves on every machine the
window shows. Each agent's rules in the signed catalog say how it is
installed: its npm package, its mise tool, or its vendor's install script.
An agent without one, such as Cursor Agent, is listed when it is installed
but left for you to install.
Termada tells what installed an agent from where its command really lies
(npm, mise, Homebrew, uv, or the agent's own installer) and updates it
that way, so no second copy appears. Every step runs through your login
shell, as your panes do, and never asks for root: when npm's global folder
is not yours, an install goes under `~/.local`.

Each machine is asked what is on offer when the window reaches it and
every six hours. When an agent there is behind, the bell offers
**Update all** (Enter), which updates each one listed, or **Not now**
(`x`), which stops offering those versions on that machine. After an
update, each chat running that agent starts again on the new version, in
the same conversation, once it is idle with nothing typed in its input
box; a busy chat waits, and one that would lose its conversation is left
as it is. New chat installs a missing agent when you start a chat with
it. One install of an agent runs at a time on a machine: starting it
again, from another window or a shell, waits for the one running and
then finds it installed. From a shell:

```sh
termada agent versions        # each agent: version and what installed it, an install running,
                              # what would install a missing one, or why Termada cannot
termada agent install codex   # install one here
termada agent update          # update every agent here that is behind
termada agent update claude   # update one
```

Agents installed some other way, such as by a script that put them in
`~/.opencode`, are listed but left for you to update. Homebrew, uv, and
agents that update themselves do not say what is on offer, so the bell
does not offer them.

Connecting an agent adds Termada's hooks or plugin to its own settings, so
it reports to Termada instead of Termada reading its screen, and gives it
Termada's tools (see [Agents working together](#agents-working-together)).
With no agent named, `termada connect` connects every agent whose own folder
is on this machine and prints one line for each: connected, updated,
already connected, or why it failed. Run it again after updating Termada to
bring older connections up to date; new sessions pick up the change.
What each agent reports once connected:

| Agent | Connected through | Reports |
|---|---|---|
| `claude` (Claude Code) | hooks in `settings.json` | state, task title, questions and permission requests, turns, context use, usage-limit reset |
| `codex` (Codex) | hooks in `hooks.json` | state, requests, plans to approve, turns, context use, usage-limit reset |
| `pi`, `omp` (Oh My Pi), `kilo`, `opencode` | a plugin the agent loads | state, the conversation, turns |
| `kimi` (Kimi Code), `mastracode` | hooks | state, the conversation, turns |
| `hermes` (Hermes Agent) | a plugin, enabled in `config.yaml` | the conversation and turns |
| `agy` (Antigravity CLI), `copilot`, `cursor`, `devin`, `droid`, `gemini` (Gemini CLI), `grok`, `letta`, `qodercli`, `qwen` | hooks | the conversation and turns |

Not every agent says how a turn ended. Antigravity, Copilot, Grok, Letta, and
Qwen send nothing when you cancel a turn, Antigravity nothing when you refuse
a tool, and Copilot nothing when a model call fails:
such a turn shows as interrupted once the next prompt starts. Gemini CLI
reports a cancelled or failed turn as finished.

Knowing the conversation lets a pane resume it after a restart. Connecting
adds Termada's entries after your own, keeps your comments and formatting
byte for byte, and refuses when the agent's own folder is missing, except
for Claude Code, Codex and MastraCode, whose folders it creates.
`termada disconnect` takes out exactly what `connect` added. `termada
doctor` lists every agent here, connected or not, and the command that
connects one that is not.

The tools come from a server named `termada` that runs `termada mcp` from
the binary that connected the agent, in the agent's own MCP settings, in
the folder its hooks or plugin use:

| Agent | Where the server goes |
|---|---|
| `claude` | user MCP servers in `~/.claude.json`, or `.claude.json` in `$CLAUDE_CONFIG_DIR` |
| `codex`, `grok` | `[mcp_servers.termada]` in `config.toml` |
| `gemini`, `qwen`, `qodercli` | `mcpServers` in `settings.json` |
| `cursor`, `droid`, `kimi`, `mastracode`, `pi`, `omp` | `mcpServers` in `mcp.json` |
| `copilot` | `mcpServers` in `mcp-config.json` |
| `agy`, `devin` | `mcpServers` in `mcp_config.json` |
| `kilo` | `mcp` in `kilo.json`, or in `kilo.jsonc` when only that file exists |
| `opencode` | `mcp.servers` in `opencode.json`, or in `opencode.jsonc` when only that file exists |
| `hermes` | `mcp_servers` in `config.yaml` |

Doctor says "no agent tools yet" for an agent connected before Termada had
them; `termada connect` adds them. Letta Code keeps MCP servers in each
Letta agent rather than in a file, so a new agent would not have Termada's;
it uses the command line instead. Gemini CLI turns MCP servers off in a
folder you have not trusted, so its agent has the tools only in trusted
folders.

Codex runs no hook until you approve it: after connecting, open Codex and
approve Termada's hooks in `/hooks`. `termada connect` and `termada doctor`
say so until you do. Connecting also sets `[features] hooks = true` in
Codex's `config.toml`, and disconnecting puts the file back as it was.

Rows in the navigator show the agent's permission mode when it is not the
default (`plan`, `auto` for accepting edits, `bypass`) and how full its
context is when the agent reports it (`ctx 62%`, or `ctx 120k` when the
window is unknown). While a usage limit holds, the row says when it lifts
(`limit until 3:00 PM`) and the turn shows as interrupted, not failed. When the
agent's manifest names a mode key, as Claude Code's does (shift+tab), the
pane menu has **Switch mode**. Press Esc to interrupt an agent and its row
turns idle once its prompt is back on screen, even when the agent sends no
hook for it.

Subagents an agent runs show under its row while they work (`↳ Explore`),
with their worktree's name when one works in its own git worktree
(`↳ Plan · worktree feature-x`). Claude Code's subagents and Codex threads
started by another thread are listed this way.

Claude Code and Codex panes 60 columns or wider show a strip of short bars
down their left edge, one for each message you sent, read from the agent's
transcript: the file its hook reported, else the conversation's file under
`~/.claude/projects` or `~/.codex/sessions`. Bars for the messages on screen
are brighter. Point at the strip and a card shows your message with the
start of the agent's reply, and arrows go to the previous and next message;
a click scrolls the agent's own screen there, as the mouse wheel would.
Typing, the wheel, or a click in the pane stops the scroll. On a phone, **This chat**
beside the switch screen's **Agents** heading lists the same messages;
tap one to go there. Claude Code's list starts at its last compaction, as its screen does.

Each agent's detection rules are built in, and new ones arrive without a
Termada release: two minutes after the daemon starts, and every six hours,
it fetches the published catalog and uses a manifest newer than its own
only when the catalog's Ed25519 signature matches the key built into
Termada and the file matches the signed SHA-256. A catalog that fails
these checks, or offers an older manifest than the one in use, changes
nothing. `termada agent rules` shows where each agent's rules come
from and the last check; `--check` checks now. A file
`manifests/<agent>.toml` beside `config.toml` replaces an agent's rules
when the daemon starts. `[agents] catalog` names another catalog (an
`https://` or `file://` URL to its `index.toml`, `""` to never check) and
`catalog_key` the key it is signed with.

An agent's hooks sometimes run without knowing their pane, as in a shared
server the agent runs its conversations in. Termada
then shows the report in the pane running that conversation, or, before
the conversation has reported anything, in the only pane running that
agent in that folder. Agents running in other terminals do not show up.

## Agents working together

Once connected, every agent but Letta Code gets twenty-two tools
from Termada, over MCP, the protocol agents use for outside tools. With
them one agent can lead others: start them, give them work, hear when they
finish, answer for them, stop them, watch their pull requests, give them
work later, and run the tests or a server beside them. It can also find and
read any agent's past conversations, and arrange workspaces and sessions
when you ask it to.

- `list_agents` lists the other agents in Termada on this machine, the most
  recently active first: the name to use for each (its pane's name, else its
  pane's ID), the agent, its state, how long since it changed, its folder and
  branch, its task title, and the prompt it is on. With `query`, only the
  agents that hold every word, in any case, in their name, kind, title,
  folder, project, branch, last message, or last 20 prompts. It starts with
  who is asking, and that agent's messages that have not arrived, with why;
  it marks the caller's workers, and ends with the agents installed on each
  machine, which `start_agent` can start.
- `read_agent` shows where one agent is: its state and what it waits on, the
  prompt in progress, its last message, its last five turns with their
  prompts, outcomes, and files, the messages between the two agents, and the
  end of its screen (40 lines unless asked for more, up to 200). When it
  asks its user something, it shows each question's ID and options. With
  `diff`, it adds what the agent's newest turn changed, up to 400 lines.
- `send_message` sends it a message. `mode` controls delivery when the target
  is working: `auto` (default) delivers now if idle, or cleanly mid-turn via
  the target's inbox (`read_messages` / `wait_for_agent`) or hook context
  without touching live terminal input (falling back to idle delivery when the
  turn ends); `steer` injects immediately mid-turn into the target's terminal;
  `queue` enqueues non-blockingly for when the turn ends; `interrupt` sends
  Escape first and delivers once stopped. With `result_schema`, a JSON Schema,
  it asks for a result in that shape (see [Results](#results)).
- `read_messages` reads and acknowledges any unread messages in your own inbox
  mid-turn without waiting for your current turn to end.
- `start_agent` starts another agent (`claude`, `codex`, or any other kind
  Termada knows) in a new pane beside the caller, without taking your
  focus, and waits until it is ready; with `prompt`, it sends the agent its
  task as a message. The calling agent does not name it: the sidebar lists
  it by its task, until you rename it. Later workers stack below the first, so
  the caller keeps its half of the tab. With `scope` set to `own`, the new
  agent may act only on the panes it opens, and its own. With `worktree`
  (or a `branch`), it works in a new git worktree of its folder's
  repository instead, opened as a project of its own, so agents given
  separate tasks do not edit the same files; the worktree gets the local
  files and setup described in [Worktrees](use.md#worktrees). From a shell,
  `termada worktree new --json` names the new pane, and
  `termada agent start --pane <pane>` starts the agent in it. `args` go
  after the agent's command, such as its model. With `detached: true`, it
  starts as a standalone thread in its own tab (or worktree project) with no
  lead, receives any `prompt` directly, and never notifies the caller when
  turns end or it asks something. With `group`, it joins that group, on any
  machine, or starts it. An agent that is not
  installed fails at once, with how to install it.
- `run_command` starts a long-running server, watcher, or command in a
  background tab by default (`background: true`), and auto-closes temporary
  command panes when they exit (`keep_open: false`). Pass `background: false`
  to split beside the caller, or `keep_open: true` for an interactive shell.
  With `wait_for`, it waits up to `timeout_seconds` (60 by default) for a line
  of output holding that text and returns the line; otherwise it returns the
  first lines.
- `close_pane` stops and closes a command pane you started with `run_command`
  once its server or watcher is no longer needed.
- `wait_for_agent` waits until an agent is idle, done, or asking its user
  something (or the states in `until`), up to `timeout_seconds` (600 by
  default), then shows where it is, as `read_agent` does. Without `agent`,
  it waits for whichever of the caller's workers gets there next, on any
  machine, skipping what the caller already heard of. If a peer messages you
  while you are waiting, `wait_for_agent` wakes up immediately and returns
  the incoming message so two agents cannot deadlock waiting on each other.
- `detach_agent` detaches a worker from its lead without interrupting or
  closing it, so it keeps running as a standalone thread and stops notifying
  its lead when turns end or it asks something. Callable by the worker's lead
  or by the worker itself (omitting `agent`).
- `stop_agent` interrupts a worker's turn, as Escape would, so it waits for
  the next message; with `close`, it ends the worker and closes its pane.
  With `remove_worktree`, it also removes the worktree `start_agent` made
  for the worker, keeping its branch; that is refused while the checkout
  has changes, or while other panes are open in it.
- `answer_request` answers a worker's questions, by the IDs and options
  `read_agent` shows, or denies what it asks, with what to do instead.
  When several requests are open, `read_agent` shows the oldest one first,
  just like the sidebar. If it asks you to answer in the pane, use the
  agent's own prompt.
- `submit_result` gives the result a message asked for.
- `handoff_session`, `read_handoff` and `accept_handoff` pass a chat to another
  agent ([Handing a chat to another agent](#handing-a-chat-to-another-agent)).
- `list_sessions` lists agents' sessions, one conversation each, newest
  first, on this machine and then on each paired one: those running in a
  pane, archived ones, and ended ones whose transcript is still there. Each
  gives its ID, its agent, where it is, when it was last active, its folder
  and branch, how many turns it has, and its title or first prompt. `agent`
  and `folder` narrow the list, and `before` pages back.
- `search_sessions` finds the sessions holding every word or "quoted
  phrase" of `query`, in any case, in their prompts, everything their agent
  wrote, titles, folders and branches, and shows the turns holding most of
  them, with the text around them.
- `read_session` reads a session's turns, by its ID (or its first six or more
  characters) or a running agent's name: each prompt and everything the agent
  wrote to it, the newest ten unless `turn` and `count` say otherwise, each
  cut to 4,000 characters unless `max_chars` says more.
- `list_workspaces` lists the workspaces in the sidebar's order, with their
  IDs, folders, branches and tabs, and what runs in each pane.
- `manage_workspace` opens a workspace in a folder (`new`), renames it,
  moves it to a place in the sidebar, shows it in your window (`focus`), or
  closes it. Closing is refused while an agent in it works or asks you
  something, and for the workspace the caller is in.
- `rename` renames an agent, a workspace, or a tab, by name or ID.
- `organize_session` pins or unpins a session, puts it in a group or takes it
  out, snoozes it (for `minutes`, or
  until it needs you) or wakes it, settles or unsettles it, marks it seen,
  archives it (not the caller's own), or unarchives one by its ID.
- `manage_group` acts on every chat of a group, the caller's unless it names
  one, on this machine and each paired one: it lists them with their states and
  last answers, or renames, settles, snoozes, pins or ungroups them. Settling
  leaves chats that work, failed or need you, and says which.
- `move_session` moves a running agent's pane to a new tab, a workspace of
  its own, a new tab in another workspace, beside a tab's last pane, or
  beside another pane; it keeps running.
- `report_pr` attaches a GitHub pull request URL to the caller's (or another
  agent's) session. Termada verifies the URL against GitHub with `gh pr view`
  before persisting or displaying it, then keeps its live status, checks, and
  review decision updated in the chat card.
- `watch_pr` watches the pull request of the caller's branch, or of a
  worker's (see [Pull requests](#pull-requests)).
- `schedule` gives a prompt later, and `unschedule` drops one (see
  [Schedules](#schedules)).

The session tools read the transcripts of Claude Code and Codex in the agent
homes the daemon knows: its own, and those its sessions' transcripts are in.
Each daemon reads them as they grow and keeps what they said, the prompts and
what the agent wrote but no tool output, in `transcripts.cbor` in its state
folder (readable by you alone), so a session archived and freed since stays
searchable. The first read after an update can take a minute on a machine
with many gigabytes of transcripts; until then a search says some may be
missing. Codex compresses a conversation left alone for some days
(`.jsonl.zst`) and unpacks it when it resumes it; Termada reads both.

Every tool takes `machine`, the name of a paired machine or an ssh host, to
work there instead, as `termada --machine` does (see
[Scripting](scripting.md#another-machine)). `list_agents` names the paired
machines. There a new agent or command opens in a new tab of the workspace
for its folder, which must be an absolute path, or in a new workspace.
Messages to and from an agent there wait and arrive as they do on one
machine, and its reply comes back the same way.

A message waits in the daemon until the receiver is free: not in a turn and
not asking its user anything. Then it is typed into the receiver as a
prompt that starts `[Message from agent "<name>" (<agent>) through Termada.
Reply with the send_message tool to "<pane>", or run: termada agent message
<pane> "<reply>"]`, so the receiver knows who wrote and how to answer, even
when two agents share a name or the sender is renamed.
Messages waiting for the same agent go as one prompt. The tool waits up to
three seconds and says whether the message arrived, or what it waits for.
A message goes only to the conversation it was sent to. It fails, with the
reason, when that pane closes or its program exits first, when another
conversation has started there, or when the agent does not take it within
five seconds of its typing; `list_agents` shows the sender what failed.
Waiting messages survive a daemon restart; arrived and failed ones are
dropped when a message is sent after they are a day old.

Each agent applies its own permission rules for MCP tools to them. Claude
Code asks before the first use of each tool in a project; to allow all
twenty-two everywhere, add `"mcp__termada"` to `permissions.allow` in
`~/.claude/settings.json`.

### Agent skill

To teach your agents when to use Termada's MCP tools versus its CLI, JSON API,
event stream, and native prompts, install the bundled skill package:

```sh
termada skill install            # installs into ~/.agents/skills/termada
npx skills add termada/termada   # or via the Agent Skills CLI
```

Letta Code, agents that are not connected, and shells have the
same through the command line:

```sh
termada agent find auth migration          # agents that hold every word
termada agent sessions '"rate limit"' retry  # sessions, live or ended, that hold them
termada agent session <id> --turn 12       # read a session's turns
termada agent message <name-or-pane> 'Is the migration done?'
termada agent message <name-or-pane> --mode queue 'Run tests next'
termada agent messages                     # read and acknowledge your unread inbox
termada agent read <name-or-pane>          # its screen
termada agent message <name-or-pane> 'Count the open issues' \
  --result-schema '{"type":"object","required":["count"]}'
termada agent submit '{"count":3}'         # the result a message asked for
termada schedule add standup --agent <name> --in 1h 'Sum up what changed today'
```

`termada agent message` queues the message as `send_message` does; from a
shell, the prompt has no sender line. `termada agent prompt` types a prompt
at once, word for word.

### Handing a chat to another agent

Right-click a chat, pick **Hand off to…**, then the agent. It works once the
chat's agent is idle, and also when that agent stopped at a usage limit. The
new agent carries on with what you last asked for. While it reads, the sidebar
shows one row for the chat, marked "Taking over".

Or tell your agent which one should take over and what comes next, such as
"hand this to Codex to finish the review". It calls `handoff_session` with a
short brief and ends its turn. The other agent opens in a tab of its own, in
the same group and folder with the same uncommitted files, reads the whole chat with
`read_handoff`, and takes over with `accept_handoff`. Only then does the
original settle. Its pane stays open.

The new chat gets the old one's name, pin, pull requests, workers and
schedules. The old one keeps its turns and their diffs. A chat can change
hands again: each new agent reads what every agent before it wrote.

What you and the agents said is passed on. Tool output, private reasoning,
attachments and subagents' conversations are not. Reading it grants the new
agent no permissions.

A prompt to the original before the other agent takes over takes the offer
back. While the original still works, the other agent waits. If the new agent
does not start, or the conversation cannot be read, nothing changes.

Any agent Termada can start can take over. Claude Code, Codex, OMP, Pi, Droid,
Qwen Code, OpenCode 2, Kilo, Hermes, Antigravity, Copilot, Qoder and Mastra
Code can hand a chat off; Termada cannot read the others' whole conversations.

An agent without the tools runs `termada agent handoff <agent> --brief <text>`
(`--pane <pane>` hands off another idle chat), and the new one `termada agent read-handoff`, again with `--cursor <next>` for
each page, then `termada agent accept-handoff`.

### Leads and workers

An agent started with `start_agent` is a worker of the agent that started
it, its lead, until its pane closes, its lead closes, or it is detached.
Pass `detached: true` to `start_agent` to start a standalone thread with no
lead, or detach a running worker with `detach_agent`,
`termada agent detach <target>`, `pane.unlead`, or **Detach from lead** in
the pane menu. Termada tells the lead, as a message,
when a worker's turn ends, with what it said last, and when a worker asks
its user something, on this machine or another. When a worker already
messaged its lead during the turn, the note says only that the turn ended.
A worker that stops at a screen before its prompt, such as a folder trust
question, is still the lead's worker, without its task.

Only a worker's lead may stop it or answer for it. A lead answers
questions and may deny a tool or a plan, telling the worker what to do
instead; allowing a tool or approving a plan stays with you.

### Results

A message with `result_schema` ends by telling the receiver to give its
result with `submit_result`, or from a shell with
`termada agent submit '<json>'`. Termada checks the result against the
schema's `type`, `properties`, `required`, `additionalProperties`, `items`,
`enum` and `const`, and refuses one that does not match, saying where. A
matching result goes to the sender as a message, and `read_agent` and
`wait_for_agent` show it beside the message that asked.

### Pull requests

Termada links a pull request to a chat when it sees a successful
`gh pr create` or a branch or commit identifies the chat. Viewing a pull
request or mentioning its URL alone doesn't add it.

Subfolders and symlinks into a checkout count as the same checkout.
Separate worktrees count separately. To link a PR by branch, Termada
checks the repository and branch Git pushes to, even when the remote
branch has a different name. The card can show the current branch’s PR
without linking it to the chat.

A branch can identify the only chat in a checkout or the only one working
there. A checkpoint kept for review from an earlier turn doesn't count as
work in another checkout. When two turns see the same commit arrive,
Termada needs other evidence to choose between them.

To add a link yourself, use the [pull requests list](review.md), the
`report_pr` tool, `termada pane report-pr <pane> <url>` or the
`pane.report_pr` API. Termada verifies the link with GitHub before adding
it and refreshes open pull requests every 45 seconds.

`watch_pr` watches the pull request of the agent's branch. About once a
minute Termada reads it with `gh`, and tells the agent, as a message, when
its checks finish, passing or failing, its review decision changes, it
gets a review or comment, or it is merged or closed, which ends the watch.
Open the pull request first; `gh` must be signed in.

### Schedules

`schedule` gives a prompt later: `in` a span such as `20m`, `at` a time
such as `09:00` or `2026-12-01 09:00`, and again `every` span after that,
a minute or more. The prompt goes to the agent that set it, as a reminder;
to another agent named in `agent`, as a message from it; or, with `start`,
to a new agent of that kind, as its task, with the agent that set it as
its lead. A schedule of the same name replaces it. The daemon keeps
schedules across restarts; a run missed while it was down runs once when
it is back, and the agent that set it hears of a run that fails.
`list_agents` lists them, and from a shell:

```sh
termada schedule add nightly --start codex --at 02:00 --every 1d 'Update the dependencies'
termada schedule list
termada schedule remove nightly
```

A schedule runs on the machine that keeps it, outside any scope: an agent
started with `scope` `own` cannot set one.

### Workers that keep to their own panes

An agent that starts workers can be kept from touching your other panes:

```sh
termada agent start lead --kind claude --pane <pane> --scope own
```

That agent, and whatever runs in its pane, may then act only on its own
pane and the panes opened from it, such as the workers it starts and their
panes. It can still read and list every pane. Typing into, closing or
moving any other pane fails with `out_of_scope`, through the command line,
the MCP tools and the API alike; so does anything that changes the whole
machine, such as pairing or plugins. `termada pane list --json` shows each
pane's `scope`. The limit lasts until the pane closes. It guards against
mistakes, not a hostile program, which runs as you.

## Requests

When an agent asks for something (permission to run a tool, answers to its
questions, approval of a plan), its row shows that it needs you. Answer in
the agent's pane as usual, or from anywhere with the command line:

```sh
termada request list                      # what agents are asking now
termada request show <id>                 # the text, tool input, and choices
termada request answer <id> --allow
termada request answer <id> --deny --message 'Use the staging database'
termada request answer <id> --choose <question>=<label>
```

An ID can be cut to its first few characters, and `show` gives each
question's ID. The first answer wins, wherever it comes from. `answer`
exits with status 1 when the agent did not take the answer. A request
clears when the agent reports the answer or Termada sees its dialog close.
Another tool starting work leaves the request open. If several approvals
ask for the same command and Termada cannot tell which one finished, they
may stay listed until the turn ends. If Termada sees only the prompt on
screen, the row still shows **Needs you**. Answer in the pane.

How an answer reaches the agent depends on the agent:

- **Claude Code** waits in its permission hook for the answer. Termada
  installs that hook with a 3,900-second timeout and lets it go 15 seconds
  before then, so the question falls back to the agent's own pane.
- **Codex** never waits in a hook, so Termada types the answer into the
  pane, and only after checking that the pane still shows the same prompt
  for the same command; otherwise it types nothing and asks you to answer
  in the terminal. Typing needs the prompt described in the agent's
  manifest (`[[prompts]]`). The built-in Codex manifest has none yet, so
  Codex requests are answered in the pane for now. Questions still show
  as **Needs you** when Codex keeps working. Press **Shift+Left** in the
  pane to open them. Each reply clears its own question. If you skip a
  question and Codex sends no reply, it may stay listed until the turn ends.

## Turns

Each prompt you give an agent is a turn. A connected agent that
reports turns (the table above lists them) reports when each turn starts,
its prompt, the files its own edit tools write, and whether the turn
finished, failed, or was stopped. For every other agent, and for one that
is not connected, a turn is one stretch of work: it starts
when the agent leaves idle and ends when it is idle again, or as
interrupted when the agent quits first. When a turn starts and when it ends, Termada records the state of the pane's git worktree as a commit in
its own object store, so it never touches your branch, index, stash, refs,
or objects. It counts the files that changed between the two, and keeps
the files the agent's own edit tools wrote apart from changes made by
anything else in the same checkout.

```sh
termada turn list                 # newest first: files changed, lines, age
termada turn list --pane <pane>
termada turn diff <turn>          # the files the agent edited
termada turn diff <turn> --also   # every file that changed during the turn
```

Untracked files over 5 MB are not captured, and files that changed only
because `HEAD` moved (a pull or rebase) are left out. A turn the agent
reported knows which files it wrote; a turn of any other agent knows no
author, so `termada turn diff` shows every file that changed during it. A pane outside a git repository still
records its turns, without checkpoints.

## Workers

`termada agent spawn` starts an agent in a new tab, without taking the window
away from what you are doing, and gives it a prompt:

```sh
termada agent spawn reviewer --kind codex --role review --parent lead \
  "Review the auth change on this branch"
```

`--role review` puts `roles/review.md` from the config folder ahead of the
prompt. `--parent lead` makes the agent named `lead` its lead, as
[`start_agent`](#leads-and-workers) does.

## Sessions

A named session has its own daemon, panes and history; settings, themes and
plugins are shared. Put `--session` first:

```sh
termada --session client-work
termada --session client-work agent list
termada session list
```

Programs in a session's panes reach that session. `TERMADA_SESSION` does the
same as the flag.
