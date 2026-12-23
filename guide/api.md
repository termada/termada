# API methods

Printed by `termada api schema --markdown` for protocol 22; do not edit by hand.

Discover and invoke methods directly from the CLI:
- `termada api list [PREFIX] [--json]` lists available methods.
- `termada api describe METHOD [--json]` prints one method's parameter schema.
- `termada api call METHOD [PARAMS_JSON|-]` (or `termada api METHOD '{...}'`) calls a method.
- `termada api schema --json` prints the full JSON Schema (requests, replies, and events).

You can also send one JSON line directly on the socket in `TERMADA_API_SOCKET`:
`{"id": "1", "method": "pane.list", "params": {}}`.
The answer is one line with the same `id` and a `result` or an `error`.

## agent

### `agent.list`

No parameters.

### `agent.get`

- `target` (string, required)

### `agent.read`

- `source` (`visible` | `recent` | `recent_unwrapped` | `detection`, required)
- `target` (string, required)
- `format` (`text` | `ansi`, optional)
- `lines` (integer or null, optional)
- `strip_ansi` (boolean, optional)

### `agent.explain`

- `target` (string, required)

### `agent.send_keys`

- `keys` (list of string, required)
- `target` (string, required)

### `agent.rename`

- `target` (string, required)
- `name` (string or null, optional)

### `agent.view.set`

A view of the agents list, as `agent.view.set` gives it.

- `source` (string, required): Who set it, such as `plugin:radar`; clearing names it.
- `filter` (AgentViewFilter or null, optional): The agents shown; all of them when `None`.
- `label` (string or null, optional): What the list's heading shows while the view is on.
- `sort` (list of AgentViewSort, optional): Their order, first key first; the list's own order when empty.

### `agent.view.clear`

- `source` (string or null, optional)

### `agent.focus`

- `target` (string, required)

### `agent.start`

- `kind` (string, required)
- `name` (string, required)
- `pane_id` (string, required)
- `args` (list of string, optional)
- `scope` (`own` or null, optional): `own` limits the agent to the panes it opens, and its own: it may read every pane but act on no other.
- `timeout_ms` (integer or null, optional): Startup timeout in milliseconds. Values must be greater than 3000 and at most 300000.

### `agent.prompt`

- `target` (string, required)
- `text` (string, required)
- `wait` (AgentPromptWaitOptions or null, optional)

### `agent.wait`

- `target` (string, required)
- `timeout_ms` (integer or null, optional)
- `until` (list of `idle` | `working` | `blocked` | `done` | `unknown`, optional)

### `agent.message`

`agent.message`: send a message to an agent, delivering immediately, steering mid-turn, queueing, or interrupting according to `mode`.

- `target` (string, required): The agent's name, pane, or session.
- `text` (string, required)
- `from_pane_id` (string or null, optional): The sender's pane, when the sender is an agent.
- `mode` (`auto` | `steer` | `queue` | `interrupt` or null, optional): How to deliver when the target is working (`auto`, `steer`, `queue`, or `interrupt`).

## briefing

### `briefing.get`

`briefing.get`: what happened, here and on every paired machine.

- `since_ms` (integer or null, optional): Since this time, in Unix milliseconds; else since the last briefing a window closed.

## comment

### `comment.list`

- `pane_id` (string, required)

### `comment.add`

`comment.add`: queue a comment on a file or lines of a diff for the pane's agent. `comment.send` delivers the queue.

- `pane_id` (string, required)
- `path` (string, required): Relative to the worktree's top folder.
- `scope` (string, required): `uncommitted`, `branch`, `session`, or a turn's ID.
- `text` (string, required)
- `lines` (CommentLines or null, optional): Left out, the comment is on the whole file.
- `worktree` (string or null, optional): The worktree's top folder; left out, the one review follows.

### `comment.edit`

`comment.edit`: change a queued comment's text. A comment being sent or delivered can no longer change.

- `comment_id` (string, required): Its ID or the start of it.
- `text` (string, required)

### `comment.delete`

A comment, by its ID or the start of it.

- `comment_id` (string, required)

### `comment.send`

- `pane_id` (string, required)

## events

### `events.subscribe`

- `subscriptions` (list of Subscription, required)

## integration

### `integration.list`

No parameters.

## layout

### `layout.export`

- `pane_id` (string or null, optional)
- `tab_id` (string or null, optional)

### `layout.apply`

- `root` (LayoutNode, required)
- `focus` (boolean, optional)
- `tab_id` (string or null, optional)
- `tab_label` (string or null, optional)
- `workspace_id` (string or null, optional)

### `layout.set_split_ratio`

- `path` (list of boolean, required)
- `ratio` (number, required)
- `pane_id` (string or null, optional)
- `tab_id` (string or null, optional)

## machine

### `machine.list`

No parameters.

## notification

### `notification.show`

- `title` (string, required)
- `body` (string or null, optional)
- `position` (`top-left` | `top-right` | `bottom-left` | `bottom-right` or null, optional)
- `sound` (`none` | `done` | `request`, optional)

## pane

### `pane.split`

- `direction` (`right` | `down`, required)
- `cwd` (string or null, optional)
- `env` (object, optional)
- `focus` (boolean, optional)
- `ratio` (number or null, optional)
- `right_click` (`termada` | `pane`, optional)
- `target_pane_id` (string or null, optional)
- `workspace_id` (string or null, optional)

### `pane.swap`

- `direction` (`left` | `right` | `up` | `down` or null, optional)
- `pane_id` (string or null, optional)
- `source_pane_id` (string or null, optional)
- `target_pane_id` (string or null, optional)

### `pane.move`

- `destination` (PaneMoveDestination, required)
- `pane_id` (string, required)
- `focus` (boolean, optional)

### `pane.zoom`

- `mode` (`toggle` | `on` | `off`, optional)
- `pane_id` (string or null, optional)

### `pane.layout`

- `pane_id` (string or null, optional)

### `pane.process_info`

- `pane_id` (string or null, optional)

### `pane.neighbor`

- `direction` (`left` | `right` | `up` | `down`, required)
- `pane_id` (string or null, optional)

### `pane.edges`

- `pane_id` (string or null, optional)

### `pane.focus_direction`

- `direction` (`left` | `right` | `up` | `down`, required)
- `pane_id` (string or null, optional)

### `pane.resize`

- `direction` (`left` | `right` | `up` | `down`, required)
- `amount` (number or null, optional)
- `pane_id` (string or null, optional)

### `pane.scroll`

- `offset_from_bottom` (integer, required)
- `pane_id` (string, required)

### `pane.clear`

- `pane_id` (string, required)

### `pane.unlead`

- `pane_id` (string, required)

### `pane.list`

- `workspace_id` (string or null, optional)

### `pane.current`

- `caller_pane_id` (string or null, optional)

### `pane.get`

- `pane_id` (string, required)

### `pane.focus`

- `pane_id` (string, required)

### `pane.input.set`

- `pane_id` (string, required)
- `right_click` (`termada` | `pane`, required)

### `pane.link.activate`

- `col` (integer, required)
- `pane_id` (string, required)
- `viewport_row` (integer, required)
- `content_revision` (integer or null, optional)
- `offset_from_bottom` (integer or null, optional)

### `pane.link.resolve`

- `col` (integer, required)
- `pane_id` (string, required)
- `viewport_row` (integer, required)
- `content_revision` (integer or null, optional)
- `offset_from_bottom` (integer or null, optional)

### `pane.rename`

- `pane_id` (string, required)
- `label` (string or null, optional)

### `pane.send_text`

- `pane_id` (string, required)
- `text` (string, required)

### `pane.send_keys`

- `keys` (list of string, required)
- `pane_id` (string, required)

### `pane.send_input`

- `pane_id` (string, required)
- `keys` (list of string, optional)
- `text` (string, optional)

### `pane.read`

- `pane_id` (string, required)
- `source` (`visible` | `recent` | `recent_unwrapped` | `detection`, required)
- `format` (`text` | `ansi`, optional)
- `lines` (integer or null, optional)
- `strip_ansi` (boolean, optional)

### `pane.report_agent`

- `agent` (string, required)
- `pane_id` (string, required)
- `source` (string, required)
- `state` (`idle` | `working` | `blocked` | `unknown`, required)
- `agent_session_id` (string or null, optional)
- `agent_session_path` (string or null, optional)
- `message` (string or null, optional)
- `resume_argv` (array or null, optional): Command that resumes this agent's session after a Termada restart. The first element must be a plain command name.
- `seq` (integer or null, optional)

### `pane.report_agent_session`

- `agent` (string, required)
- `pane_id` (string, required)
- `source` (string, required)
- `agent_session_id` (string or null, optional)
- `agent_session_path` (string or null, optional)
- `resume_argv` (array or null, optional): Command that resumes this agent's session after a Termada restart. The first element must be a plain command name.
- `seq` (integer or null, optional)
- `session_start_source` (string or null, optional)

### `pane.report_metadata`

- `pane_id` (string, required)
- `source` (string, required)
- `agent` (string or null, optional)
- `applies_to_source` (string or null, optional)
- `clear_display_agent` (boolean, optional)
- `clear_state_labels` (boolean, optional)
- `clear_title` (boolean, optional)
- `display_agent` (string or null, optional)
- `seq` (integer or null, optional)
- `state_labels` (object, optional)
- `title` (string or null, optional)
- `tokens` (object, optional)
- `ttl_ms` (integer or null, optional)

### `pane.report_pr`

Bind a GitHub pull request URL to a pane's session so Termada tracks its live state, checks, and review status across branch switches and restarts.

- `pane_id` (string, required): The pane ID.
- `url` (string, required): The GitHub pull request URL (`https://github.com/owner/repo/pull/123`).
- `title` (string or null, optional): Optional title before the daemon's first live refresh completes.

### `pane.remove_pr`

Detach a tracked pull request URL from a pane's session without changing anything on GitHub.

- `pane_id` (string, required): The pane ID.
- `url` (string, required): The tracked pull request URL to remove from the session.

### `pane.clear_agent_authority`

- `pane_id` (string, required)
- `seq` (integer or null, optional)
- `source` (string or null, optional)

### `pane.release_agent`

- `agent` (string, required)
- `pane_id` (string, required)
- `source` (string, required)
- `seq` (integer or null, optional)

### `pane.close`

- `pane_id` (string, required)

### `pane.wait_for_output`

- `match` (OutputMatch, required)
- `pane_id` (string, required)
- `source` (`visible` | `recent` | `recent_unwrapped` | `detection`, required)
- `lines` (integer or null, optional)
- `strip_ansi` (boolean, optional)
- `timeout_ms` (integer or null, optional)

## ping

### `ping`

No parameters.

## plugin

### `plugin.link`

- `path` (string, required)
- `enabled` (boolean, optional)
- `source` (PluginSourceInfo or null, optional)

### `plugin.list`

- `plugin_id` (string or null, optional)

### `plugin.unlink`

- `plugin_id` (string, required)

### `plugin.enable`

- `plugin_id` (string, required)

### `plugin.disable`

- `plugin_id` (string, required)

### `plugin.action.list`

- `plugin_id` (string or null, optional)

### `plugin.action.invoke`

- `action_id` (string, required)
- `context` (PluginInvocationContext or null, optional)
- `plugin_id` (string or null, optional)

### `plugin.log.list`

- `limit` (integer or null, optional)
- `plugin_id` (string or null, optional)

### `plugin.pane.open`

- `entrypoint` (string, required)
- `plugin_id` (string, required)
- `cwd` (string or null, optional)
- `direction` (`right` | `down` or null, optional)
- `env` (object, optional)
- `focus` (boolean, optional)
- `height` (PopupSize or null, optional)
- `placement` (`overlay` | `popup` | `split` | `tab` | `zoomed` or null, optional)
- `target_pane_id` (string or null, optional)
- `width` (PopupSize or null, optional)
- `workspace_id` (string or null, optional)

### `plugin.pane.focus`

- `pane_id` (string, required)

### `plugin.pane.close`

- `pane_id` (string, required)

## popup

### `popup.close`

No parameters.

## request

### `request.list`

`request.list`: what agents are asking now, newest first.

- `all` (boolean, optional): Also list requests resolved in the last day.

### `request.get`

`request.get`: one request, by its ID or the start of it.

- `request_id` (string, required)

### `request.answer`

`request.answer`: one decision, as `termada request answer` takes it. The first answer from anywhere wins.

- `request_id` (string, required)
- `allow` (boolean, optional): Allow the tool, or approve the plan.
- `choose` (list of string, optional): Options chosen, as `QUESTION=LABEL`.
- `deny` (boolean, optional): Deny the tool, or send the plan back.
- `message` (string or null, optional): What the agent should do instead, with `deny`.
- `text` (list of string, optional): Typed answers, as `QUESTION=TEXT`.

## review

### `review.diff`

`review.diff`: a pane's changes, as the review panel shows them.

- `pane_id` (string, required)
- `scope` (string, required): `uncommitted`, `branch`, `session`, or a turn's ID.
- `hide_whitespace` (boolean, optional): Leave out changes that only touch whitespace.
- `worktree` (string or null, optional): The worktree's top folder; left out, the one review follows.

### `review.file`

`review.file`: a file's lines in the pane's worktree, or as a turn left it.

- `pane_id` (string, required)
- `path` (string, required): Relative to the repository's top folder.
- `turn_id` (string or null, optional)

### `review.pull_request`

- `pane_id` (string, required)

## server

### `server.reload_config`

No parameters.

## session

### `session.snapshot`

No parameters.

## tab

### `tab.create`

- `cwd` (string or null, optional)
- `env` (object, optional)
- `focus` (boolean, optional)
- `label` (string or null, optional)
- `workspace_id` (string or null, optional)

### `tab.list`

- `workspace_id` (string or null, optional)

### `tab.get`

- `tab_id` (string, required)

### `tab.focus`

- `tab_id` (string, required)

### `tab.rename`

- `label` (string, required)
- `tab_id` (string, required)

### `tab.move`

- `insert_index` (integer, required)
- `tab_id` (string, required)

### `tab.close`

- `tab_id` (string, required)

## turn

### `turn.list`

`turn.list`: turns, newest first.

- `pane_id` (string or null, optional): Only this pane's turns.

### `turn.get`

Target one turn, by its ID or a unique prefix of it.

- `turn_id` (string, required)

### `turn.diff`

`turn.diff`: what a turn changed, as a patch.

- `turn_id` (string, required)
- `also` (boolean, optional): Every file that changed during the turn, not only the agent's.

### `turn.restore_plan`

`turn.restore_plan`: what restoring a turn would change, without changing it.

- `turn_id` (string, required)
- `worktree` (string or null, optional): The worktree's top folder; left out, the one review follows.

### `turn.restore`

`turn.restore`: put files from a restore plan back to before the turn. The worktree is saved first, so `turn.restore_undo` brings them back.

- `files` (list of string, required): The plan's `files`.
- `turn_id` (string, required)
- `worktree` (string or null, optional): The plan's `top`; left out, the worktree review follows.

### `turn.restore_undo`

Target one turn, by its ID or a unique prefix of it.

- `turn_id` (string, required)

## workspace

### `workspace.create`

- `cwd` (string or null, optional)
- `env` (object, optional)
- `focus` (boolean, optional)
- `label` (string or null, optional): A folder that already has a workspace gets a tab there, unless this is another name.
- `source_workspace_id` (string or null, optional): Workspace whose focused pane supplies the `follow` cwd policy.

### `workspace.list`

No parameters.

### `workspace.get`

- `workspace_id` (string, required)

### `workspace.focus`

- `workspace_id` (string, required)

### `workspace.rename`

- `label` (string, required)
- `workspace_id` (string, required)

### `workspace.move`

- `insert_index` (integer, required)
- `workspace_id` (string, required)

### `workspace.move_block`

- `workspace_ids` (list of string, required)
- `before_workspace_id` (string or null, optional)

### `workspace.report_metadata`

- `source` (string, required)
- `tokens` (object, required)
- `workspace_id` (string, required)
- `seq` (integer or null, optional)
- `ttl_ms` (integer or null, optional)

### `workspace.close`

- `workspace_id` (string, required)
- `close_group` (boolean, optional)

## worktree

### `worktree.list`

- `cwd` (string or null, optional)
- `trust_repository` (boolean, optional)
- `workspace_id` (string or null, optional)

### `worktree.create`

- `base` (string or null, optional)
- `branch` (string or null, optional)
- `cwd` (string or null, optional)
- `focus` (boolean, optional)
- `label` (string or null, optional)
- `path` (string or null, optional)
- `trust_repository` (boolean, optional)
- `workspace_id` (string or null, optional)

### `worktree.open`

- `branch` (string or null, optional)
- `cwd` (string or null, optional)
- `focus` (boolean, optional)
- `label` (string or null, optional)
- `path` (string or null, optional)
- `trust_repository` (boolean, optional)
- `workspace_id` (string or null, optional)

### `worktree.remove`

- `workspace_id` (string, required)
- `force` (boolean, optional)
- `trust_repository` (boolean, optional)
