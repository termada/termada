// Installed by termada; `termada connect kilo` overwrites it.
// Add your own plugins beside this one instead of editing it.
// Adapted from Herdr's src/integration/assets (Copyright Herdr contributors,
// Apache-2.0; see NOTICE), with Termada's variable names.
// TERMADA_INTEGRATION_ID=kilo
// termadaTurns, termadaRootSession and termadaEditedPaths come from
// opencode/turns.js, which install appends to this file.

import net from "node:net";

const SOURCE = "termada:kilo";
const AGENT = "kilo";
let reportSeq = Date.now() * 1000;
let requestChain = Promise.resolve();
// Each subagent session's parent, so a subagent's edits count for the
// pane's root session.
const parents = new Map();

function nextReportSeq() {
  reportSeq += 1;
  return reportSeq;
}

function sessionIDFromProperties(properties) {
  return typeof properties?.sessionID === "string" && properties.sessionID
    ? properties.sessionID
    : undefined;
}

function stateFromSessionStatus(status) {
  if (typeof status !== "string") {
    return undefined;
  }
  switch (status.toLowerCase()) {
    case "idle":
      return "idle";
    case "active":
    case "busy":
    case "pending":
    case "running":
    case "streaming":
    case "working":
      return "working";
    default:
      return undefined;
  }
}

// Reports go out one at a time, in order, each numbered as it is sent:
// Termada drops a report older than one it already has.
function request(method, params) {
  const pending = requestChain.then(() => requestOnce(method, params));
  requestChain = pending.catch(() => {});
  return pending;
}

function requestOnce(method, params) {
  const paneId = process.env.TERMADA_PANE_ID;
  const socketPath = process.env.TERMADA_SOCKET_PATH;

  if (!paneId || !socketPath) {
    return Promise.resolve();
  }

  const socketEndpoint =
    process.platform === "win32" ? `\\\\.\\pipe\\${socketPath}` : socketPath;

  const requestId = `${SOURCE}:${Date.now()}:${Math.floor(Math.random() * 1_000_000)
    .toString()
    .padStart(6, "0")}`;
  const request = {
    id: requestId,
    method,
    params: {
      pane_id: paneId,
      source: SOURCE,
      agent: AGENT,
      seq: nextReportSeq(),
      ...params,
    },
  };

  return new Promise((resolve) => {
    const client = net.createConnection(socketEndpoint, () => {
      client.write(`${JSON.stringify(request)}\n`);
    });

    const finish = () => {
      client.destroy();
      resolve();
    };

    client.setTimeout(500, finish);
    client.on("data", finish);
    client.on("error", finish);
    client.on("end", finish);
    client.on("close", resolve);
  });
}

function reportSession(sessionID) {
  if (!sessionID) {
    return Promise.resolve();
  }
  return request("pane.report_agent_session", {
    agent_session_id: sessionID,
    session_start_source: "startup",
  });
}

function reportState(state, sessionID) {
  const params = { state };
  if (sessionID) {
    params.agent_session_id = sessionID;
  }
  return request("pane.report_agent", params);
}

export const TermadaAgentStatePlugin = async (input) => {
  if (
    process.env.TERMADA_ENV !== "1" ||
    !process.env.TERMADA_SOCKET_PATH ||
    !process.env.TERMADA_PANE_ID
  ) {
    return {};
  }

  const directory = input?.directory ?? process.cwd();
  const turns = termadaTurns(request, (id) => termadaRootSession(parents, id), () => directory);

  return {
    "chat.message": async ({ sessionID }) => {
      await reportState("working", sessionID);
    },
    event: async ({ event }) => {
      const type = event?.type;
      const properties = event?.properties ?? {};
      const sessionID = sessionIDFromProperties(properties);
      const info = properties.info;
      if (info?.id && info.parentID) {
        parents.set(info.id, info.parentID);
      }
      turns.observe(type, properties);

      switch (type) {
        case "session.created":
        case "session.updated":
          await reportSession(sessionID);
          break;
        case "session.status": {
          const state = stateFromSessionStatus(properties.status);
          if (state) {
            await reportState(state, sessionID);
          } else {
            await reportSession(sessionID);
          }
          break;
        }
        case "tool.execute.before":
        case "tool.execute.after":
        case "permission.replied":
        case "question.replied":
        case "question.rejected":
        case "session.compacted":
          await reportState("working", sessionID);
          break;
        case "permission.asked":
        case "question.asked":
        case "session.error":
          await reportState("blocked", sessionID);
          break;
        case "session.idle":
          await reportState("idle", sessionID);
          break;
        case "session.deleted":
          break;
        default:
          break;
      }
    },
  };
};
