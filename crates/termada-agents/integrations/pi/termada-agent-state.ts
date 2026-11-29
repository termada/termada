// Installed by termada; `termada connect pi` overwrites it.
// Add your own plugins beside this one instead of editing it.
// Adapted from Herdr's src/integration/assets (Copyright Herdr contributors,
// Apache-2.0; see NOTICE), with Termada's variable names.
// TERMADA_INTEGRATION_ID=pi
// @ts-nocheck

import net from "node:net";
import path from "node:path";

const TERMADA_ENV = process.env.TERMADA_ENV;
const socketPath = process.env.TERMADA_SOCKET_PATH;
const socketEndpoint =
  process.platform === "win32" && socketPath ? `\\\\.\\pipe\\${socketPath}` : socketPath;
const paneId = process.env.TERMADA_PANE_ID;
const source = "termada:pi";

function enabled() {
  return TERMADA_ENV === "1" && !!socketPath && !!paneId;
}

function sendRequestAttempt(request: unknown, timeoutMs: number): Promise<boolean> {
  if (!enabled()) {
    return Promise.resolve(true);
  }

  return new Promise((resolve) => {
    let done = false;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    const finish = (delivered: boolean) => {
      if (done) return;
      done = true;
      if (timeout) {
        clearTimeout(timeout);
      }
      socket.destroy();
      resolve(delivered);
    };

    const socket = net.createConnection(socketEndpoint!);
    socket.on("error", () => finish(false));
    socket.on("connect", () => socket.write(`${JSON.stringify(request)}\n`));
    socket.on("data", () => finish(true));
    socket.on("end", () => finish(false));
    timeout = setTimeout(() => finish(false), timeoutMs);
    timeout.unref?.();
  });
}

async function sendRequest(request: unknown): Promise<void> {
  if (await sendRequestAttempt(request, 500)) {
    return;
  }
  await sendRequestAttempt(request, 1500);
}

type AgentState = "working" | "blocked" | "idle";

type QueuedState = {
  state: AgentState;
  message?: string;
};

// The tools that write files, whose calls name the files as Pi's own.
const EDIT_TOOLS = new Set(["edit", "write"]);

let reportSeq = Date.now() * 1000;
let currentAgentSessionId: string | undefined;
let currentAgentSessionPath: string | undefined;

function nextReportSeq(): number {
  reportSeq += 1;
  return reportSeq;
}

function updateSessionRef(ctx: any): void {
  try {
    const file = ctx?.sessionManager?.getSessionFile?.();
    currentAgentSessionPath =
      typeof file === "string" &&
      (path.posix.isAbsolute(file) || path.win32.isAbsolute(file))
        ? file
        : undefined;
  } catch {
    currentAgentSessionPath = undefined;
  }

  try {
    const id = ctx?.sessionManager?.getSessionId?.();
    currentAgentSessionId = typeof id === "string" && id.length > 0 ? id : undefined;
  } catch {
    currentAgentSessionId = undefined;
  }
}

function withSessionRef(params: Record<string, unknown>): Record<string, unknown> {
  if (currentAgentSessionPath) {
    return { ...params, agent_session_path: currentAgentSessionPath };
  }
  if (currentAgentSessionId) {
    return { ...params, agent_session_id: currentAgentSessionId };
  }
  return params;
}

function currentSessionRef(): Record<string, unknown> | undefined {
  if (currentAgentSessionPath) {
    return { agent_session_path: currentAgentSessionPath };
  }
  if (currentAgentSessionId) {
    return { agent_session_id: currentAgentSessionId };
  }
  return undefined;
}

// Every report goes out in order, numbered as it is sent: Termada drops a
// report older than one it already has from this source.
let sendChain: Promise<void> = Promise.resolve();

function send(method: string, params: Record<string, unknown>): Promise<void> {
  const next = sendChain.then(() =>
    sendRequest({
      id: `${source}:${Date.now()}:${Math.random().toString(36).slice(2)}`,
      method,
      params: { pane_id: paneId, source, agent: "pi", ...params, seq: nextReportSeq() },
    }),
  );
  sendChain = next.catch(() => {});
  return next;
}

function reportSession(sessionStartSource?: string): Promise<void> {
  const sessionRef = currentSessionRef();
  if (!sessionRef) {
    return Promise.resolve();
  }
  return send("pane.report_agent_session", {
    session_start_source: sessionStartSource,
    ...sessionRef,
  });
}

function sendState(state: AgentState, message?: string): Promise<void> {
  return send("pane.report_agent", withSessionRef({ state, message }));
}

function reportTurn(phase: string, fields: Record<string, unknown>): Promise<void> {
  return send("pane.report_turn", withSessionRef({ phase, ...fields }));
}

// The file an edit tool's arguments name, made absolute against `cwd`.
function editedPath(args: any, cwd: string): string | undefined {
  const file = args?.path ?? args?.file_path ?? args?.filePath;
  return typeof file === "string" && file ? path.resolve(cwd, file) : undefined;
}

// The last assistant message among `messages`.
function lastAssistantMessage(messages: unknown): any | undefined {
  const list = Array.isArray(messages) ? messages : [];
  return [...list].reverse().find((m: any) => m?.role === "assistant");
}

// The text of an assistant message.
function messageText(message: any): string | undefined {
  const content = message?.content;
  const text =
    typeof content === "string"
      ? content
      : Array.isArray(content)
        ? content
            .filter((part: any) => part?.type === "text" && typeof part.text === "string")
            .map((part: any) => part.text)
            .join("\n")
        : "";
  return text.trim() || undefined;
}

// How a turn ended, from the agent's last message: stopped, failed, or
// finished with its last words.
function turnEnding(message: any): [string, Record<string, unknown>] {
  if (message?.stopReason === "aborted") {
    return ["interrupted", {}];
  }
  if (message?.stopReason === "error") {
    return ["failed", { error: String(message.errorMessage ?? "") || undefined }];
  }
  return ["end", { summary: messageText(message) }];
}

let sendInFlight = false;
let queuedState: QueuedState | undefined;

function queueState(state: AgentState, message?: string): void {
  queuedState = { state, message };
  if (!sendInFlight) {
    void drainStateQueue();
  }
}

async function drainStateQueue(): Promise<void> {
  if (sendInFlight) {
    return;
  }

  sendInFlight = true;
  try {
    while (queuedState) {
      const next = queuedState;
      queuedState = undefined;
      await sendState(next.state, next.message);
    }
  } finally {
    sendInFlight = false;
    if (queuedState) {
      void drainStateQueue();
    }
  }
}

export default function (pi) {
  if (!enabled()) {
    return;
  }

  let agentActive = false;
  let blockedCount = 0;
  let blockedMessage: string | undefined;
  let lastState: AgentState | undefined;
  let lastMessage: string | undefined;
  let rootSession = false;
  // The turn: open from the agent's start until it is idle again, with the
  // prompt that started it and how it ended.
  let turnOpen = false;
  let prompt: string | undefined;
  let ending: any;
  let aborted = false;
  const editCalls = new Map<string, string>();

  function desiredState() {
    if (blockedCount > 0) {
      return { state: "blocked" as const, message: blockedMessage };
    }
    if (agentActive) {
      return { state: "working" as const, message: undefined };
    }
    return { state: "idle" as const, message: undefined };
  }

  function publishState(force = false) {
    const next = desiredState();
    if (!force && next.state === lastState && next.message === lastMessage) {
      return;
    }
    lastState = next.state;
    lastMessage = next.message;
    queueState(next.state, next.message);
    if (next.state === "idle" && turnOpen) {
      turnOpen = false;
      const [phase, fields] = aborted ? ["interrupted", {}] : turnEnding(ending);
      void reportTurn(phase, fields);
    }
  }

  pi.events.on("termada:blocked", (data) => {
    if (!rootSession) {
      return;
    }
    if (!data?.active) {
      blockedCount = Math.max(0, blockedCount - 1);
      if (blockedCount === 0) {
        blockedMessage = undefined;
      }
      publishState();
      return;
    }

    blockedCount += 1;
    blockedMessage = data.label;
    publishState();
  });

  pi.on("session_start", async (event, ctx) => {
    // TUI only: RPC/JSON/print modes are headless (no PTY termada can display),
    // and RPC still reports hasUI=true, so mode is the reliable gate.
    if (ctx?.mode !== "tui") {
      return;
    }
    rootSession = true;
    updateSessionRef(ctx);
    await reportSession(event?.reason);
    // A reload can replace this extension mid-run without emitting another agent_start.
    agentActive = ctx?.isIdle?.() === false;
    publishState(true);
  });

  pi.on("input", (event) => {
    if (rootSession && event?.source !== "extension" && typeof event?.text === "string") {
      prompt = event.text;
    }
  });

  pi.on("before_agent_start", (event) => {
    if (rootSession && event?.messageType === "user" && typeof event?.prompt === "string") {
      prompt ??= event.prompt;
    }
  });

  pi.on("agent_start", (_event, ctx) => {
    if (!rootSession) {
      return;
    }
    updateSessionRef(ctx);
    void reportSession();
    if (!turnOpen) {
      turnOpen = true;
      ending = undefined;
      aborted = false;
      void reportTurn("start", { prompt });
      prompt = undefined;
    }
    agentActive = true;
    publishState();
  });

  pi.on("tool_execution_start", (event, ctx) => {
    const file = EDIT_TOOLS.has(event?.toolName) && editedPath(event?.args, ctx?.cwd ?? process.cwd());
    if (rootSession && file && event?.toolCallId) {
      editCalls.set(event.toolCallId, file);
    }
  });

  pi.on("tool_execution_end", (event) => {
    const file = editCalls.get(event?.toolCallId);
    editCalls.delete(event?.toolCallId);
    if (rootSession && file && event?.isError !== true) {
      void send("pane.report_files_edited", { paths: [file] });
    }
  });

  pi.on("agent_end", (event) => {
    if (rootSession) {
      ending = lastAssistantMessage(event?.messages);
    }
  });

  pi.on("agent_settled", (event, ctx) => {
    if (!rootSession || ctx?.isIdle?.() !== true) {
      return;
    }

    aborted = event?.aborted === true;
    agentActive = false;
    publishState();
  });
}
