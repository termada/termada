"""Hermes plugin installed by termada to report resumable session identity,
and each turn: its prompt, the files Hermes's edit tools wrote, and its end.

Adapted from Herdr's src/integration/assets (Copyright Herdr contributors,
Apache-2.0; see NOTICE), with Termada's variable names and command.
"""

# TERMADA_INTEGRATION_ID=hermes

from __future__ import annotations

import os
import subprocess
import threading
import time

_SOURCE = "termada:hermes"
_AGENT = "hermes"
_INTERACTIVE_PLATFORMS = {"cli", "tui", "desktop", "acp"}
# The tools that write files, whose calls name the files as Hermes's own.
_EDIT_TOOLS = {"write_file", "patch"}
_PATCH_HEADERS = ("*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: ")

# The session whose turn is open in this process, if any.
_turn_session: str | None = None


def _pane_id() -> str | None:
    if os.environ.get("TERMADA_ENV") != "1":
        return None
    return os.environ.get("TERMADA_PANE_ID", "").strip() or None


def _report(subcommand: str, *args: str) -> None:
    if _pane_id() is None:
        return
    command = [
        os.environ.get("TERMADA_BIN_PATH") or "termada",
        "pane",
        subcommand,
        "--source",
        _SOURCE,
        "--seq",
        str(time.time_ns()),
        *args,
    ]
    try:
        kwargs = {"timeout": 1, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        if os.name == "nt":
            kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW
        subprocess.run(command, check=False, **kwargs)
    except Exception:
        pass


def _send_session(session_id: str, start_source: str) -> None:
    _report(
        "report-agent-session",
        "--agent",
        _AGENT,
        "--agent-session-id",
        session_id,
        "--session-start-source",
        start_source,
    )


def _report_session(start_source: str, **kwargs) -> None:
    if kwargs.get("platform") not in _INTERACTIVE_PLATFORMS:
        return
    session_id = kwargs.get("session_id")
    if not isinstance(session_id, str) or not session_id:
        return
    _send_session(session_id, start_source)


def _session_started(**kwargs) -> None:
    _report_session("startup", **kwargs)


def _session_reset(**kwargs) -> None:
    _report_session("new", **kwargs)


def _session_observed(**kwargs) -> None:
    if kwargs.get("platform") == "cli":
        _report_session("resume", **kwargs)


def _in_review() -> bool:
    """Hermes's background review: a fork of the agent that shares the
    session, runs in its own thread, and is no turn of the user's."""
    return threading.current_thread().name == "bg-review"


def _text(value) -> str | None:
    return value if isinstance(value, str) and value.strip() else None


def _turn_started(**kwargs) -> None:
    """A user turn reaches the model: the turn starts with its prompt."""
    global _turn_session
    if _in_review():
        return
    _session_observed(**kwargs)
    session_id = _text(kwargs.get("session_id"))
    if kwargs.get("platform") not in _INTERACTIVE_PLATFORMS or session_id is None:
        return
    _turn_session = session_id
    args = ["--phase", "start", "--agent-session-id", session_id]
    prompt = _text(kwargs.get("user_message"))
    if prompt is not None:
        args.append(f"--prompt={prompt}")
    _report("report-turn", *args)


def _edited_paths(args) -> list[str]:
    if not isinstance(args, dict):
        return []
    path = _text(args.get("path"))
    if path is not None:
        return [path]
    patch = _text(args.get("patch")) or ""
    return [
        line[len(header):].strip()
        for line in patch.splitlines()
        for header in _PATCH_HEADERS
        if line.startswith(header)
    ]


def _tool_finished(**kwargs) -> None:
    """An edit tool returned during an open turn: its files are Hermes's."""
    if _turn_session is None or kwargs.get("tool_name") not in _EDIT_TOOLS:
        return
    paths = _edited_paths(kwargs.get("args"))
    if paths:
        _report("report-files-edited", *[f"--path={p}" for p in paths])


def _turn_ended(**kwargs) -> None:
    """The turn's tool loop finished: the turn ends with Hermes's reply.
    A subagent's loop ends no turn of the user's. The session ID is no
    test: compression can give the session a new one mid-turn."""
    global _turn_session
    if _turn_session is None or _in_review() or kwargs.get("platform") not in _INTERACTIVE_PLATFORMS:
        return
    args = ["--phase", "end", "--agent-session-id", _turn_session]
    summary = _text(kwargs.get("assistant_response"))
    if summary is not None:
        args.append(f"--summary={summary}")
    _turn_session = None
    _report("report-turn", *args)


def register(ctx):
    ctx.register_hook("on_session_start", _session_started)
    ctx.register_hook("on_session_reset", _session_reset)
    ctx.register_hook("pre_llm_call", _turn_started)
    ctx.register_hook("post_tool_call", _tool_finished)
    ctx.register_hook("post_llm_call", _turn_ended)
