# Review

`prefix d` opens the review panel beside the focused agent. Each tab has
its own panel: one opened in a tab stays with that tab, and other tabs
show none until you open theirs. In narrow windows, or after `f`, the
panel covers the panes while it has the keys. `q`, or clicking `×` on its
tab line, closes it; `esc` gives the keys back to the pane, and `prefix d`
returns to the panel.

The panel opens on the agent's latest turn, or on its uncommitted changes
when it has no turns yet. Its header names what it shows; `s`, or
clicking that name, opens the scope menu:

| Scope | Shows |
|-------|-------|
| Latest turn | The newest turn that changed files, moving on to each new turn as it starts |
| Turn ▸ | One turn, picked from the list |
| All turns | Every turn of the session together, from before the first to after the last |
| Uncommitted | `HEAD` against the worktree |
| Changes vs base | The branch since its base |
| Change base ▸ | Pick the base from the branches, typing to filter |

A turn covers every worktree its agent changed files in, not only the
agent's own folder: an agent that starts in the main checkout and edits a
linked worktree has that turn shown in the linked worktree. If you open
a checkout through a symbolic link, review and restore follow the checkout
Git found when the turn started. Each scope shows one worktree.
By default the panel follows the agent: it shows the
worktree where the agent's newest turn changed most. When there is more
than one worktree to show, the header names the one shown,
`⌂ feature-x ▾`, and `w`, or clicking that name, opens the worktree menu:

| Row | Does |
|-----|------|
| Follow the agent | Go back to following, naming the worktree that is now |
| Each worktree the agent worked in, newest first | Show it, with its latest turn, file count and age |
| The agent's folder | Show the pane's own folder when no turn worked there |
| Each other checkout of the repository | Show it, named by its branch and by any other agent working there |
| Review, for each other agent of the workspace | Review that agent instead, following it |

`1` to `9` pick a row, and `<` and `>` step to the previous and next
worktree without opening the menu. A picked worktree always shows what
changed there. Latest turn becomes the agent's newest turn that changed
it; in a worktree no turn of the agent changed, the panel shows Changes
vs base instead, and stepping on to a worktree the agent did change shows
its latest turn again. A turn picked from the turn list stays while it
changed the worktree. Uncommitted and Changes vs base stay as they are,
showing that worktree's, and staging works on it. The turn list names a turn's worktree when it is not the one shown.

The diff refreshes every 2 seconds, or up to every 10 when a worktree is
slow to compare, and at once when a turn ends. Code is
coloured once the plain diff is up, using the terminal's own 16 colours;
files over 1 MiB, binary files, and unknown kinds stay plain. A turn's
header shows the newest test and lint result from the commands Claude ran
in it, such as `tests passed · lint failed`. When there is nothing to
show, the panel says why and which keys show something else.

The panel has tabs: Diff, Files, and Processes. `1` to `3` pick one,
`tab` and `shift+tab` step through them, and clicking a name shows it. The
line at the panel's foot lists the tab's main keys, and `?` lists them
all. The keys below are the Diff tab's.

The Diff tab is one list of every changed file, with the file list
beside it grouping the files under their folders; clicking a file there
goes to it. Each file is a heading, `▸ M src/store.rs  +2 −1`, and every
file starts closed, so the list loads at once however large the change.
`enter` opens the file under the cursor, and its lines arrive a moment
later; `z` opens every file, and the window keeps that choice. While you
scroll through an open file its heading stays on the first row. Between
hunks, a line such as `⋯ 12 lines · fn load(` says how many unchanged
lines are left out and where the next hunk sits. Even with every file
open, deleted files and lock files, such as `Cargo.lock` or
`package-lock.json`, start closed. A file with more than 10,000 changed
lines is not shown in the panel: `e` opens it in your editor. Close a file
you have read, or mark it viewed: a viewed file closes, shows `✓` in the
heading and the file list, and counts in the header as `2/4 viewed`. A
mark holds for the diff you viewed: when the file changes again, the mark
goes and the file opens. Closing the panel keeps its open files and marks
for the tab, so opening it there again brings them back.

| Key | In the panel |
|-----|--------------|
| `s` | The scope menu |
| `w` | The worktree menu: follow the agent, pick a worktree, or review another agent |
| `<` `>` | The previous and next worktree |
| `t`, `[`, `]` | The latest turn, an older turn, a newer turn |
| `u` | Uncommitted changes |
| `b` | The branch against its base; `b` again picks the base |
| `j` `k`, `pgup` `pgdn`, `g` `G` | Move |
| `n` `N` | Next and previous file |
| `left` `right` | Scroll long lines sideways |
| `enter`, `o` | Open or close the file; clicking or tapping its heading does too. On a `⋯ 12 lines` line, `enter` shows the unchanged lines it stands for, and hides them again |
| `z` | Open every file, or close them all; the window keeps the choice |
| `v` | Mark the file viewed, close it and move to the next; on a viewed file, unmark it |
| `d` | Unified or side by side, in every panel of the window, staying on the same line |
| `f` | Cover the panes with the panel while it has the keys, or put it back beside them |
| `l` | Hide or show the list of files |
| `W` | Toggle line wrapping in diffs (wrapped by default; press `W` to cut long lines at the edge instead) |
| `i` | Hide or show changes that only touch whitespace; the window keeps the choice |
| `e` | Open the file under the cursor in `$EDITOR`, at that line |
| `V` | Start or end a line selection; dragging with the mouse selects too |
| `c` | Comment on the selected lines, the line under the cursor, or a file heading's whole file; on a comment, edit it |
| `x` | Delete the comment under the cursor |
| `S` | Send the session's comments to the agent as one prompt |
| `R` | On a turn: restore its files in the worktree shown to before it, after confirming the list |
| `E` | On a turn: the same, then put its prompt back in the agent's input, unsent |
| `U` | Undo the turn's last restore |
| `space` | On uncommitted changes: stage the file under the cursor, or unstage it when all of it is staged |
| `A` | On uncommitted changes: stage every file |
| `C` | Commit what is staged, or every change when nothing is, after asking for the message |
| `P` | Push the branch, setting `origin` as its upstream the first time, after confirming |
| `O` | Open a pull request with `gh`, after confirming |
| `r` | Refresh |
| `?` | Every key of the tab |
| `esc` | Give the keys back to the pane |
| `q` | Close the panel |

A window keeps its panels: after an update or a restart each tab's panel
comes back with its scope, its tab and its viewed marks, unfocused. The
side-by-side, cover, file-list, wrap and open-every-file choices are kept
too, and a new window starts with the last window's.

On uncommitted changes the file list marks staged files: `●` when all of
the change is staged, `◐` when the worktree has more.

Commit, push, pull request, pull and publish run in a temporary pane beside the agent's,
so git hooks, credential prompts, and `gh`'s questions work as usual. The
pane closes by itself when the command succeeds; when it fails, it stays
with the output until you press Enter.

The Files tab browses the repository: the worktree, a turn as it ended,
or any branch or commit. It starts as a tree of closed folders, each with
its count of files and of changed files; a folder holding only one folder
shares its row (`src/store/`). Folders of dependencies and build output,
such as `node_modules`, `vendor` and `target`, come last and dim. Changed
files are marked `M`: in the worktree against `HEAD`, in a commit against
its parent, in a turn by the turn. Listings stop at 20,000 files.

The search looks through every file, in open folders or closed. Type the
letters of the path in order, any case, with gaps: `strdsk` finds
`store/disk.rs`. Unbroken matches, matches in the file name and at the
start of a word rank first; files inside dependency folders rank last.

| Key | In the Files tab |
|-----|------------------|
| `enter` | Open the file, or open or close the folder; in the history, browse at that branch or commit |
| `→` `←` | Open, close the folder; `←` on a file goes to its folder |
| `/` | Search; `↑` `↓` move through the results, `enter` opens one, `esc` stops typing, `esc` again clears it |
| `n` `N` | In an open file: the next, previous file, through the search's results or the whole tree |
| `z` | Open every folder but dependency and build folders, or close them all |
| `c` | Changed files only, every folder open |
| `h` | The history: branches, then the newest 200 commits |
| `w` | The worktree |
| `t`, `[`, `]` | This turn, an older turn, a newer turn, as it ended |
| `e` | Open the file in `$EDITOR`, at the cursor's line; worktree only |
| `r` | Refresh |
| `esc` | Close the file or history, then give the keys back to the pane |

The wheel scrolls the list or the open file; a tap opens a file or opens
or closes a folder. The heading's `open all` or `close all`, top right,
does what `z` does.

The Processes tab lists the commands running in the chat, such as a dev
server, a watcher or a build the agent started: each with its command
line, how long it has run, and the pages it serves. A port counts as a
page when it answers a web request with a page or a redirect; the agent's
own ports do not show. It checks again every two seconds while shown.
`j` `k` move, `enter` or `o` opens the command's page in the browser, `x`
stops the command after confirming, and `r` checks at once. A tap on
`Open ↗` or `■ Stop` does the same. Stop ends the command and what it
started, and nothing outside the chat.

## The chat card

The list button in the window's top-right corner, beside the bell (in the
header on a phone), opens the chat card for the focused chat; so does
`prefix shift+c`. A dot on the button says there is something to do:
yellow for changes to commit, push or pull, red for failing checks. The
card has three sections:

- **Changes**: the branch, what has been done (files changed, commits not
  pushed, commits to pull), and the next git step: commit, push and open a
  pull request; commit and push; push; pull; or publish a repository with
  no remote as a private GitHub repository. With nothing to do it says
  why, such as `Up to date`, or what is yours to do, such as `Diverged:
  rebase or merge first`. With `gh` signed out or missing it stops at
  push. `More git steps` lists the single steps, and `Review ›` opens the
  panel's Diff tab. A commit asks for its message; `ctrl+u` clears what
  you typed.
- **Pull requests**, for a repository with a remote or any verified PRs
  tracked on the session: shows the current branch's PR plus every verified PR
  the session created or touched (via `gh pr create` in that pane, commits
  produced by its turns, active branch discovery, or
  `report_pr`), with live checks, review decision, and comments.
  Open and draft PRs appear first, newest activity first. The branch icon
  marks the current branch's PR. Expand **past pull requests** to see merged
  and closed PRs in the same order. When none are open, the two most recent
  stay visible. Older records without GitHub activity times use the last
  recorded local update.
  With [CLI tracking](config.md) on, Termada also checks the
  URL printed by `gh pr create` when an agent bypasses the wrapper, even
  after several successful checks or inside a subshell. The command can
  also save its output and immediately show it with `head`, `tail` or `cat`.
  Use `gh pr create >result && cat result` so a failed command cannot
  display an old result. Give the create a literal `--title`, or keep PR
  lookups in a separate command: without a title Termada cannot tell which
  of the two printed a link.
  For a batch, use separate `gh pr create -R owner/repo` commands or a
  `for` loop over a literal list ending each iteration with that command.
  Termada needs a successful exit and one distinct URL per creation (up
  to 32).
  When multiple agents work in the same folder, the branch alone does
  not identify which session created a PR. Termada checks the author and
  creation time on GitHub. A successful project script can also report
  creation by printing a line like `Opened release PR: URL` or
  `Created pull request: URL`. The script must take a literal `--title`
  and either `--body` or `--body-file`. For both scripts and direct commands
  with a literal title, the title must match on GitHub and the PR must have
  been created within 30 seconds of completion, or within 10 minutes when
  the command also names its branch with `--head`. The command may go on to
  other work, such as waiting for checks, if it prints no other PR's URL.
  If GitHub times out or is
  temporarily unavailable, Termada retries verification up to four times
  while the daemon is running. It never repeats the create command.
  Mentioning a PR in a reply does not attach it to the session.
  If the agent records completed commands with turn IDs, Termada can recover a missed hook while the turn is running.
  If a filter hides the URL, Termada can still check a literal `--head`
  against the repository and a five-second creation window. If neither
  result can be verified, you can use `report_pr`.

  Click **Remove** on a tracked PR in the chat card or select its row
  and press Delete. The card stays open. This only removes the link from
  this chat. The PR stays unchanged on GitHub and other chats keep their links.
  Automatic discovery remembers the removal after a restart. Use
  `report_pr` to add the link back. The current branch’s PR remains visible.

  Selecting a PR opens **PR Preview** inline inside the review panel
  with three sub-tabs:
  - **Summary**: rendered Markdown description, reviewers, labels, clickable
    links and `<details>` disclosures (`e` or click), and live CI check chips.
    Cancelled jobs stay in GitHub Actions history. Termada leaves them out
    of check totals and feedback for the agent.
  - **Timeline**: failing checks and actionable open review comments (hiding
    resolved/outdated threads and automated bot summaries behind `a`), with
    diff hunks, `<details>` toggles (`e`), checkboxes (`space`), browser open
    (`o`), immediate send to the agent (`enter`/`s`), or queue in Diff (`Q`)
    to edit before sending.
  - **Code**: unified pull request diff with folder-grouped file tree, `/`
    path filter, sticky file headers, and line wrapping (`W`).
  - **Checks**: `c`, or a click on a GitHub Actions check, shows its run
    over the sub-tabs: every job and step, open at the first step that
    failed, with the end of its log. `↑` `↓` pick a step and `enter` reads
    its log, `s` sends a failed step's log to the agent's queue, `R` reruns
    the failed jobs after asking, and `esc` goes back. A run that is still
    going refreshes every five seconds. Other checks open in the browser.
  - Header controls adapt to the PR's GitHub state (`Squash and merge`,
    `Enable auto-merge`, `Ready for review`, `Resolve conflicts`, overflow
    menu `.`), with inline confirmations inside the side panel so the agent's
    pane stays uncovered. `↗` opens the PR in your browser locally — or copies
    the URL to your clipboard over SSH/mosh (via OSC 52). Without a PR, `+` or
    `Create a pull request` opens one, or says why it cannot (`gh` not signed
    in or not installed).
- **Running**: the commands running beside the agent, a page's port on
  its right to open it, and `View all` for the panel's Processes tab.

The card opens with the next git step chosen, so `enter` runs it. `j`
`k` move, `enter` acts, `r` asks again, and `esc` closes. The card asks
`git` every few seconds and `gh` every minute, only for the focused chat.

A server on a paired machine opens in this device's browser through
Termada Link: Termada listens on this device's loopback, at the same port
number when it is free, and carries each connection to the machine, which
checks every time that the pane's programs still listen there. Nothing
opens on the network, and a device paired to look only cannot open ports.
A machine reached over ssh says the `ssh -L` line to use instead.

Review opens on the repository of the agent's folder — or, when the pane
started outside git, follows the repository the session's newest turn touched —
and `w` shows any other repository the turn changed.

`R` puts back the files the shown turn and the turns after it changed in
the worktree on screen, shell edits included, to how they were before the
turn. The question lists the files and warns when `HEAD` moved or a file
changed since the agent finished. When another agent worked in the same
worktree, only the files this agent's edit tools wrote are restored, and
not those the other agent wrote too. Files git ignores have no saved copy
and stay as they are. Other worktrees the turn changed are named, and `w`
switches to them to restore them too. The worktree is saved first, so `U`
undoes the restore, and a Claude agent is told which files changed with its
next prompt. Restoring waits while the agent is in a turn.

`E` does the same and puts the turn's prompt back in the agent's input,
unsent, to edit and send. The conversation stays as it was: agents have no
command to cut it back to an earlier turn.

Without opening the panel, a chat's menu (right-click it, or its row's
menu in the sidebar) has **Undo turn N** for its last finished turn: the
same restore, after the same question. Once done, the item reads **Redo
turn N** and undoes the restore. The palette finds both as **Undo the
chat's last turn**.

Comments queue on the agent's conversation. `S` sends them all as one
prompt that cites each file, line range, and excerpt, typed once the agent
is idle at its prompt. If the agent does not confirm the prompt within 5
seconds, the comments go back to the queue marked not delivered; they are
never typed twice. A new conversation in the same pane never receives
them.

The base is the one you picked for the session, otherwise the first that
exists of the branch's `gh-merge-base` setting, the repository's entry in
`[review.bases]`, `origin`'s default branch, `main`, and `master`. A picked
base that no longer exists is reported, and `b` picks another; it is never
swapped for another silently.

```toml
[review.bases]
"~/code/api" = "develop"
```

Diffs of uncommitted changes and branches include untracked files and
write no commit.

A turn snapshots its agent's folder when it starts, and the worktrees the
session changed files in during its last five turns. Claude Code, Codex,
Copilot, Devin, Droid, Gemini CLI, Grok, Kimi Code, Letta, MastraCode,
Qoder, and Qwen also report each file just before they write it, so the
first edit in any other worktree is snapshotted before it lands; the edit
waits at most 3 seconds for that.

For Claude Code and Codex, Termada can also snapshot an existing linked
worktree before a shell command runs there. It uses the working directory
or a literal path in a leading `cd`, such as `cd ../billing && make`.
If you connected Claude Code before this hook was added, run
`termada connect claude` and start a new session to pick it up.

A shell edit appears under
**also changed** because the hook names the folder without identifying
each file the command wrote. A script that changes folders internally or
writes elsewhere can still change files outside the turn's snapshots.

When a snapshot fails, or the daemon stops before a turn is counted, the
turn says **changes unavailable** instead of showing an older diff or edits
made after it. The daemon log says what failed.

Every agent has turns. A connected agent that reports turns (see
[Agents](agents.md#connecting-agents)) reports them with the prompt and the
files it writes. For any other agent a turn runs from when
it starts working until it is idle again, as the sidebar's Working and
Done show it: it has no prompt and marks no file as also changed. `R`
restores what changed in its worktree, unless another agent worked there
too, since this agent does not say which files it wrote.

After updating, run `termada connect` again; it brings every older
connection up to date, and `termada connect --dry-run` shows which are.

Turn checkpoints live in Termada's own object folder, never in the
repository. They are kept for 30 days and within 2048 MB in all; past
the size cap the oldest go first, but never a session's newest turn.
Both limits are set in the config:

```toml
[review]
checkpoint_days = 30
checkpoint_max_mb = 2048
```
