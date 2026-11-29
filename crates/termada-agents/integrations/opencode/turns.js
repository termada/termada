
// Turn reports shared by Termada's OpenCode and Kilo plugins. Install
// appends this file to each plugin file, so every installed file stands
// alone; it declares only functions, which the plugin code above calls.

import termadaPath from "node:path";

// The files an edit tool's input names, made absolute against `cwd`: the
// file `edit` or `write` wrote, or each file a patch adds, changes, moves,
// or deletes. Any other tool names none.
function termadaEditedPaths(tool, input, cwd) {
  const name = typeof tool === "string" ? tool.toLowerCase() : "";
  const files =
    name === "edit" || name === "write"
      ? [input?.path ?? input?.filePath ?? input?.file_path]
      : name === "patch" || name === "apply_patch"
        ? termadaPatchPaths(input?.patchText ?? input?.patch)
        : [];
  return files.flatMap((file) =>
    typeof file !== "string" || !file
      ? []
      : termadaPath.isAbsolute(file)
        ? [file]
        : cwd
          ? [termadaPath.resolve(cwd, file)]
          : [],
  );
}

function termadaPatchPaths(text) {
  const heads = ["*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: "];
  return typeof text !== "string"
    ? []
    : text.split("\n").flatMap((line) => {
        const trimmed = line.trim();
        const head = heads.find((h) => trimmed.startsWith(h));
        return head ? [trimmed.slice(head.length).trim()] : [];
      });
}

// The root of a session, through the parents `parents` has seen.
function termadaRootSession(parents, sessionID) {
  const seen = new Set();
  let id = sessionID;
  while (parents.has(id) && !seen.has(id)) {
    seen.add(id);
    id = parents.get(id);
  }
  return id;
}

// The agent's plan tools, by name, as its Termada integration lists them;
// install writes them in. A finished call of one in the pane's root session
// goes to Termada, which reads the plan from its input.
const termadaPlanTools = new Set(/*@PLAN_TOOLS@*/ []);

// Turns from OpenCode 1's events: a turn runs from the pane's root session
// going busy until it is idle again, with the prompt the user sent, the
// files the agent's edit tools wrote (in subagent sessions too), and its
// last words or the error it stopped on. `rootOf` gives the pane's root
// session for an event's session, or nothing for another pane's; `cwdOf`
// the folder a session's relative paths start from; `send` reports.
function termadaTurns(send, rootOf, cwdOf) {
  const roles = new Map();
  const prompts = new Map();
  const reported = new Set();
  let open;

  function close(phase, fields) {
    if (!open) return;
    const root = open.root;
    open = undefined;
    send("pane.report_turn", { phase, agent_session_id: root, ...fields });
  }

  function start(root) {
    if (open?.root === root) return;
    // Another root's turn left without its end: its session lost the pane.
    close("interrupted", {});
    open = { root };
    reported.clear();
    const prompt = prompts.get(root);
    prompts.delete(root);
    send("pane.report_turn", { phase: "start", agent_session_id: root, prompt });
  }

  function finish(root) {
    if (open?.root !== root) return;
    const error = open.error;
    if (error?.name === "MessageAbortedError") close("interrupted", {});
    else if (error) close("failed", { error: error.data?.message ?? error.message ?? error.name });
    else close("end", { summary: open.text });
  }

  function remember(messageID, role) {
    roles.set(messageID, role);
    if (roles.size > 1000) roles.delete(roles.keys().next().value);
  }

  function observe(type, properties) {
    const p = properties ?? {};
    switch (type) {
      case "message.updated": {
        const info = p.info;
        if (typeof info?.id !== "string") return;
        remember(info.id, info.role);
        if (info.role === "assistant" && info.error && open?.root === info.sessionID) {
          open.error = info.error;
        }
        return;
      }
      case "message.part.updated": {
        const part = p.part;
        const root = rootOf(part?.sessionID);
        if (!root) return;
        const role = roles.get(part.messageID);
        if (part.type === "text" && part.sessionID === root && !part.synthetic) {
          // A prompt sent during a turn joins it; only one sent between
          // turns starts the next.
          if (role === "user" && open?.root !== root) prompts.set(root, part.text);
          if (role === "assistant" && open?.root === root) open.text = part.text;
        } else if (part.type === "tool" && part.state?.status === "completed" && !reported.has(part.id)) {
          const paths = termadaEditedPaths(part.tool, part.state.input, cwdOf(part.sessionID));
          if (paths.length) {
            reported.add(part.id);
            send("pane.report_files_edited", { paths });
          }
          if (termadaPlanTools.has(part.tool) && part.sessionID === root) {
            reported.add(part.id);
            send("pane.report_tool", { tool: part.tool, input: part.state.input });
          }
        }
        return;
      }
      case "session.status": {
        if (!p.sessionID || rootOf(p.sessionID) !== p.sessionID) return;
        const kind = p.status?.type;
        if (kind === "busy" || kind === "retry") start(p.sessionID);
        else if (kind === "idle") finish(p.sessionID);
        return;
      }
      case "session.idle":
        if (p.sessionID && rootOf(p.sessionID) === p.sessionID) finish(p.sessionID);
        return;
      case "session.error":
        if (p.sessionID && open?.root === p.sessionID) open.error = p.error;
        return;
      default:
        return;
    }
  }

  return {
    observe,
    events: ["message.updated", "message.part.updated", "session.status", "session.idle", "session.error"],
  };
}
