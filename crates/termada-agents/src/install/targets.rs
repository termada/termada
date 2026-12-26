//! Where each agent keeps its settings, and which hooks it gets.

use super::*;

/// Which tool calls, or sources, a hook entry runs for.
#[derive(Clone, Copy)]
pub(super) enum Matcher {
    /// Those this regular expression matches.
    Text(&'static str),
    /// The integration's edit tools.
    Edits,
    /// The integration's edit and plan tools, whose finished calls
    /// Termada reads.
    Finished,
}

/// One hook entry install adds.
pub(super) struct Hook {
    pub(super) event: &'static str,
    pub(super) matcher: Option<Matcher>,
    /// What the event means, passed to the script as its word.
    pub(super) action: Option<HookAction>,
    /// In the unit the agent reads: seconds for most, milliseconds for
    /// Qwen and Letta.
    pub(super) timeout: u32,
}

pub(super) const fn hook(event: &'static str, action: Option<HookAction>, timeout: u32) -> Hook {
    Hook {
        event,
        matcher: None,
        action,
        timeout,
    }
}

/// A hook entry for the integration's edit tools only.
pub(super) const fn edits(event: &'static str, action: Option<HookAction>, timeout: u32) -> Hook {
    Hook {
        matcher: Some(Matcher::Edits),
        ..hook(event, action, timeout)
    }
}

/// A hook entry for the calls of the integration's edit and plan tools
/// that finished.
pub(super) const fn finished(
    event: &'static str,
    action: Option<HookAction>,
    timeout: u32,
) -> Hook {
    Hook {
        matcher: Some(Matcher::Finished),
        ..hook(event, action, timeout)
    }
}

/// Where an agent keeps its settings.
pub(super) enum Home {
    /// The folder an environment variable names, else these folders under
    /// the home folder.
    Env(&'static str, &'static [&'static str]),
    /// The folder `env` names when given and set, else
    /// `$XDG_CONFIG_HOME/<name>`, else `~/.config/<name>`.
    XdgConfig {
        env: Option<&'static str>,
        name: &'static str,
    },
    /// These folders under the home folder.
    Fixed(&'static [&'static str]),
    /// OMP's folder: `$PI_CODING_AGENT_DIR`, else `~/<$PI_CONFIG_DIR or
    /// .omp>/agent`.
    Omp,
}

/// How the agent's file holds hook entries.
pub(super) enum Shape {
    /// In the top-level `hooks` object, per event, as Claude Code does:
    /// `{ "matcher": …, "hooks": [{ "type": "command", … }] }`. `quiet`
    /// adds `"quiet": true`, which keeps Letta from showing the hook.
    Nested { quiet: bool },
    /// In `hooks`, one `{ "type": "command", "bash": …, "timeoutSec": … }`
    /// per entry, as GitHub Copilot CLI reads them.
    Direct,
    /// In `hooks`, one `{ "command": … }` per entry, as Cursor reads them.
    Simple,
    /// Per event at the top of the file, `{ "type": "command", "command": …,
    /// "timeout": …, "matcher": { "tool_name": … }, "description": … }`, as
    /// MastraCode reads them.
    Flat,
    /// In a top-level block of this name that Termada owns whole, mapping
    /// each event to `[{ "type": "command", "command": …, "timeout": … }]`,
    /// or for a tool event to `[{ "matcher": …, "hooks": [{ … }] }]`, as
    /// Antigravity CLI reads them.
    Named(&'static str),
    /// A file of Termada's own, in Claude Code's shape, which remove
    /// deletes; Grok reads every file in its hooks folder.
    OwnFile,
    /// A marked block of `[[hooks]]` tables in a TOML file, as Kimi Code
    /// reads them.
    TomlBlock,
    /// Plugin files the agent loads from a folder: the hooks file is the
    /// main one, and the others go beside it. `enable_in` names a YAML file
    /// in the agent's folder whose `plugins.enabled` must list the plugin.
    Plugin {
        files: &'static [(&'static str, &'static str)],
        enable_in: Option<&'static str>,
    },
    /// OpenCode's plugins: the hooks file is the server plugin, the TUI
    /// plugin goes in OpenCode's folder, and both TUI config lists name it.
    OpenCode,
}

/// OpenCode's plugin files, by path in its folder; the first is the main
/// one. The plugins that report turns end with the turn code they share
/// with Kilo's.
pub(super) const OPENCODE_FILES: [(&str, &str); 3] = [
    (
        "plugins/termada-agent-state.js",
        concat!(
            include_str!("../../integrations/opencode/termada-agent-state.js"),
            include_str!("../../integrations/opencode/turns.js"),
        ),
    ),
    (
        "termada-tui-session.js",
        concat!(
            include_str!("../../integrations/opencode/termada-tui-session.js"),
            include_str!("../../integrations/opencode/turns.js"),
        ),
    ),
    (
        "termada-opencode/tui.js",
        include_str!("../../integrations/opencode/tui.js"),
    ),
];

/// The text of a hooks file install creates.
pub(super) const EMPTY: &str = "{}\n";

/// What MastraCode shows for Termada's hooks.
pub(super) const FLAT_DESCRIPTION: &str = "Report agent state to Termada";

/// One agent's integration.
pub(super) struct Target {
    pub(super) agent: &'static str,
    /// The agent's name in messages.
    pub(super) name: &'static str,
    pub(super) home: Home,
    /// The hooks file in the agent's folder.
    pub(super) file: &'static str,
    /// The script's folder beside the hooks file, if not the same one.
    pub(super) script_dir: Option<&'static str>,
    pub(super) shape: Shape,
    pub(super) hooks: &'static [Hook],
    /// The agent's tools that write files, as its hooks name them: their
    /// calls report the files as the agent's own.
    pub(super) edit_tools: &'static [&'static str],
    /// The agent's tools whose calls hold its plan, and where.
    pub(super) plan_tools: &'static [PlanTool],
    /// Hooks run only with `[features] hooks = true` in `config.toml`.
    pub(super) needs_feature: bool,
    /// Install refuses when the agent's folder is missing, so no folders
    /// are made for an agent that is not there.
    pub(super) requires_home: bool,
    /// The text of the hooks file when install creates it.
    pub(super) seed: &'static str,
    /// Where the agent lists its MCP servers, when Termada adds its own.
    pub(super) mcp: Option<Servers>,
}

pub(super) const TARGETS: [Target; 19] = [
    Target {
        agent: "claude",
        name: "Claude Code",
        home: Home::Env("CLAUDE_CONFIG_DIR", &[".claude"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Nested { quiet: false },
        // The `PermissionRequest` hook waits for an answer from outside the
        // pane.
        hooks: &[
            Hook {
                matcher: Some(SESSION_START),
                ..hook("SessionStart", None, TIMEOUT_SECS)
            },
            hook("UserPromptSubmit", None, TIMEOUT_SECS),
            Hook {
                matcher: Some(Matcher::Edits),
                ..hook("PreToolUse", None, TIMEOUT_SECS)
            },
            Hook {
                matcher: Some(Matcher::Text("^Bash$")),
                ..hook("PreToolUse", Some(HookAction::Editing), TIMEOUT_SECS)
            },
            hook("PermissionRequest", None, PERMISSION_WAIT_SECS),
            hook("PostToolUse", None, TIMEOUT_SECS),
            hook("PostToolUseFailure", None, TIMEOUT_SECS),
            hook("Stop", None, TIMEOUT_SECS),
            hook("StopFailure", None, TIMEOUT_SECS),
            hook("SessionEnd", None, TIMEOUT_SECS),
            hook("SubagentStart", None, TIMEOUT_SECS),
            hook("SubagentStop", None, TIMEOUT_SECS),
        ],
        edit_tools: &["Edit", "Write", "MultiEdit", "NotebookEdit"],
        plan_tools: CLAUDE_PLAN,
        needs_feature: false,
        requires_home: false,
        seed: EMPTY,
        mcp: Some(mcp_config::CLAUDE),
    },
    Target {
        agent: "codex",
        name: "Codex",
        home: Home::Env("CODEX_HOME", &[".codex"]),
        file: "hooks.json",
        script_dir: None,
        shape: Shape::Nested { quiet: false },
        // Codex's hooks never wait.
        hooks: &[
            hook("SessionStart", None, TIMEOUT_SECS),
            hook("UserPromptSubmit", None, TIMEOUT_SECS),
            hook("PreToolUse", None, TIMEOUT_SECS),
            hook("PermissionRequest", None, TIMEOUT_SECS),
            hook("PostToolUse", None, TIMEOUT_SECS),
            hook("Stop", None, TIMEOUT_SECS),
            hook("Interrupt", None, CODEX_ENDING_SECS),
            hook("SessionEnd", None, CODEX_ENDING_SECS),
        ],
        edit_tools: &["apply_patch"],
        plan_tools: &[UPDATE_PLAN],
        needs_feature: true,
        requires_home: false,
        seed: EMPTY,
        // One server can serve every conversation, outside their panes.
        mcp: Some(mcp_config::CONFIG_TOML.called_by("threadId")),
    },
    Target {
        agent: "devin",
        name: "Devin",
        home: Home::XdgConfig {
            env: None,
            name: "devin",
        },
        file: "config.json",
        script_dir: None,
        shape: Shape::Nested { quiet: false },
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_SECS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_SECS),
            edits("PreToolUse", EDITING, TIMEOUT_SECS),
            finished("PostToolUse", EDITED, TIMEOUT_SECS),
            hook("PermissionRequest", SESSION, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
        ],
        edit_tools: &["edit", "write", "apply_patch", "notebook_edit"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["mcp_config.json"])),
    },
    Target {
        agent: "droid",
        name: "Droid",
        home: Home::Fixed(&[".factory"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Nested { quiet: false },
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_SECS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_SECS),
            edits("PreToolUse", EDITING, TIMEOUT_SECS),
            finished("PostToolUse", EDITED, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
        ],
        edit_tools: &["Create", "Edit", "ApplyPatch"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["mcp.json"])),
    },
    Target {
        agent: "gemini",
        name: "Gemini CLI",
        home: Home::Fixed(&[".gemini"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Nested { quiet: false },
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_MS),
            hook("BeforeAgent", PROMPT, TIMEOUT_MS),
            edits("BeforeTool", EDITING, TIMEOUT_MS),
            finished("AfterTool", EDITED, TIMEOUT_MS),
            hook("AfterAgent", STOP, TIMEOUT_MS),
        ],
        edit_tools: &["write_file", "replace"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["settings.json"])),
    },
    Target {
        agent: "qodercli",
        name: "Qoder CLI",
        home: Home::Env("QODER_CONFIG_DIR", &[".qoder"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Nested { quiet: false },
        hooks: &[
            Hook {
                matcher: Some(Matcher::Text("*")),
                ..hook("SessionStart", SESSION, TIMEOUT_SECS)
            },
            hook("UserPromptSubmit", PROMPT, TIMEOUT_SECS),
            edits("PreToolUse", EDITING, TIMEOUT_SECS),
            finished("PostToolUse", EDITED, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
        ],
        edit_tools: &["Write", "Edit"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["settings.json"])),
    },
    Target {
        agent: "qwen",
        name: "Qwen Code",
        home: Home::Env("QWEN_HOME", &[".qwen"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Nested { quiet: false },
        hooks: &[
            Hook {
                matcher: Some(Matcher::Text("*")),
                ..hook("SessionStart", SESSION, TIMEOUT_MS)
            },
            hook("UserPromptSubmit", PROMPT, TIMEOUT_MS),
            edits("PreToolUse", EDITING, TIMEOUT_MS),
            finished("PostToolUse", EDITED, TIMEOUT_MS),
            hook("Stop", STOP, TIMEOUT_MS),
            hook("StopFailure", FAILED, TIMEOUT_MS),
        ],
        edit_tools: &["write_file", "edit"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["settings.json"])),
    },
    Target {
        agent: "letta",
        name: "Letta Code",
        home: Home::Fixed(&[".letta"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Nested { quiet: true },
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_MS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_MS),
            edits("PreToolUse", EDITING, TIMEOUT_MS),
            finished("PostToolUse", EDITED, TIMEOUT_MS),
            hook("Stop", STOP, TIMEOUT_MS),
            hook("Notification", FAILED, TIMEOUT_MS),
        ],
        edit_tools: &["Write", "Edit", "MultiEdit", "ApplyPatch"],
        plan_tools: &[PlanTool {
            name: "UpdatePlan",
            ..UPDATE_PLAN
        }],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        // Letta Code keeps MCP servers per Letta agent, so a new agent
        // would not get Termada's.
        mcp: None,
    },
    Target {
        agent: "copilot",
        name: "GitHub Copilot CLI",
        home: Home::Env("COPILOT_HOME", &[".copilot"]),
        file: "settings.json",
        script_dir: Some("hooks"),
        shape: Shape::Direct,
        // Copilot runs every entry for every tool; the reader keeps the
        // edit tools' calls.
        hooks: &[
            hook("SessionStart", None, TIMEOUT_SECS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_SECS),
            hook("PreToolUse", EDITING, TIMEOUT_SECS),
            hook("PostToolUse", EDITED, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
        ],
        edit_tools: &["Write", "Edit"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["mcp-config.json"])),
    },
    Target {
        agent: "cursor",
        name: "Cursor Agent",
        home: Home::Env("CURSOR_CONFIG_DIR", &[".cursor"]),
        file: "hooks.json",
        script_dir: None,
        shape: Shape::Simple,
        // `afterFileEdit` fires only for edits, and names the file itself.
        hooks: &[
            hook("sessionStart", SESSION, TIMEOUT_SECS),
            hook("beforeSubmitPrompt", PROMPT, TIMEOUT_SECS),
            hook("afterFileEdit", EDITED, TIMEOUT_SECS),
            hook("stop", STOP, TIMEOUT_SECS),
        ],
        edit_tools: &[],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: "{\n  \"version\": 1\n}\n",
        mcp: Some(mcp_config::mcp_servers_in(&["mcp.json"])),
    },
    Target {
        agent: "mastracode",
        name: "MastraCode",
        home: Home::Fixed(&[".mastracode"]),
        file: "hooks.json",
        script_dir: Some("hooks"),
        shape: Shape::Flat,
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_MS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_MS),
            hook("AgentStart", WORKING, TIMEOUT_MS),
            hook("PreToolUse", WORKING, TIMEOUT_MS),
            edits("PreToolUse", EDITING, TIMEOUT_MS),
            finished("PostToolUse", EDITED, TIMEOUT_MS),
            hook("PermissionRequest", BLOCKED, TIMEOUT_MS),
            hook("PermissionResult", WORKING, TIMEOUT_MS),
            hook("SubagentStart", WORKING, TIMEOUT_MS),
            hook("SubagentEnd", WORKING, TIMEOUT_MS),
            hook("Interrupt", IDLE, TIMEOUT_MS),
            hook("AgentEnd", IDLE, TIMEOUT_MS),
            hook("Stop", STOP, TIMEOUT_MS),
        ],
        edit_tools: &[
            "write_file",
            "string_replace_lsp",
            "ast_smart_edit",
            "delete_file",
        ],
        plan_tools: &[],
        needs_feature: false,
        requires_home: false,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["mcp.json"])),
    },
    Target {
        agent: "agy",
        name: "Antigravity CLI",
        home: Home::Env("ANTIGRAVITY_CLI_CONFIG_DIR", &[".gemini", "config"]),
        file: "hooks.json",
        script_dir: Some("hooks"),
        shape: Shape::Named("termada"),
        // `PreInvocation` runs before every model call, a resumed
        // conversation's too; `SessionStart` misses those. Nothing runs on
        // Esc or a refused tool. Screen rules give the state.
        hooks: &[
            hook("PreInvocation", SESSION, TIMEOUT_SECS),
            hook("PreInvocation", PROMPT, TIMEOUT_SECS),
            edits("PreToolUse", EDITING, TIMEOUT_SECS),
            finished("PostToolUse", EDITED, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
        ],
        edit_tools: &["write_file", "edit_file"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::mcp_servers_in(&["mcp_config.json"])),
    },
    Target {
        agent: "grok",
        name: "Grok CLI",
        home: Home::Env("GROK_HOME", &[".grok"]),
        file: "hooks/termada.json",
        script_dir: None,
        shape: Shape::OwnFile,
        // A cancelled turn's report can come after the next prompt; its
        // turn ID keeps it from closing the new turn.
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_SECS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_SECS),
            edits("PreToolUse", EDITING, TIMEOUT_SECS),
            finished("PostToolUse", EDITED, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
            hook("StopFailure", FAILED, TIMEOUT_SECS),
            hook("StopCancelled", INTERRUPTED, TIMEOUT_SECS),
        ],
        edit_tools: &["write", "search_replace", "hashline_edit"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: EMPTY,
        mcp: Some(mcp_config::CONFIG_TOML),
    },
    Target {
        agent: "kimi",
        name: "Kimi Code",
        home: Home::Env("KIMI_CODE_HOME", &[".kimi-code"]),
        file: "config.toml",
        script_dir: Some("hooks"),
        shape: Shape::TomlBlock,
        hooks: &[
            hook("SessionStart", SESSION, TIMEOUT_SECS),
            hook("UserPromptSubmit", PROMPT, TIMEOUT_SECS),
            Hook {
                matcher: Some(Matcher::Text("^(?!AskUserQuestion$).*$")),
                ..hook("PreToolUse", WORKING, TIMEOUT_SECS)
            },
            Hook {
                matcher: Some(ASK_USER),
                ..hook("PreToolUse", BLOCKED, TIMEOUT_SECS)
            },
            edits("PreToolUse", EDITING, TIMEOUT_SECS),
            Hook {
                matcher: Some(ASK_USER),
                ..hook("PostToolUse", WORKING, TIMEOUT_SECS)
            },
            finished("PostToolUse", EDITED, TIMEOUT_SECS),
            Hook {
                matcher: Some(ASK_USER),
                ..hook("PostToolUseFailure", WORKING, TIMEOUT_SECS)
            },
            hook("SubagentStart", WORKING, TIMEOUT_SECS),
            hook("PreCompact", WORKING, TIMEOUT_SECS),
            hook("PermissionRequest", BLOCKED, TIMEOUT_SECS),
            hook("PermissionResult", WORKING, TIMEOUT_SECS),
            hook("Stop", STOP, TIMEOUT_SECS),
            hook("StopFailure", FAILED, TIMEOUT_SECS),
            hook("Interrupt", INTERRUPTED, TIMEOUT_SECS),
        ],
        edit_tools: &["Write", "Edit"],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: "",
        mcp: Some(mcp_config::mcp_servers_in(&["mcp.json"])),
    },
    Target {
        agent: "pi",
        name: "Pi",
        home: Home::Env("PI_CODING_AGENT_DIR", &[".pi", "agent"]),
        file: "extensions/termada-agent-state.ts",
        script_dir: None,
        shape: Shape::Plugin {
            files: &[(
                "termada-agent-state.ts",
                include_str!("../../integrations/pi/termada-agent-state.ts"),
            )],
            enable_in: None,
        },
        hooks: &[],
        edit_tools: &[],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: "",
        mcp: Some(mcp_config::mcp_servers_in(&["mcp.json"])),
    },
    Target {
        agent: "omp",
        name: "Oh My Pi",
        home: Home::Omp,
        file: "extensions/termada-omp-agent-state.ts",
        script_dir: None,
        shape: Shape::Plugin {
            files: &[(
                "termada-omp-agent-state.ts",
                include_str!("../../integrations/omp/termada-omp-agent-state.ts"),
            )],
            enable_in: None,
        },
        hooks: &[],
        edit_tools: &[],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: "",
        mcp: Some(mcp_config::mcp_servers_in(&["mcp.json"])),
    },
    Target {
        agent: "kilo",
        name: "Kilo",
        home: Home::XdgConfig {
            env: None,
            name: "kilo",
        },
        file: "plugin/termada-agent-state.js",
        script_dir: None,
        shape: Shape::Plugin {
            files: &[(
                "termada-agent-state.js",
                concat!(
                    include_str!("../../integrations/kilo/termada-agent-state.js"),
                    include_str!("../../integrations/opencode/turns.js"),
                ),
            )],
            enable_in: None,
        },
        hooks: &[],
        edit_tools: &[],
        plan_tools: &[TODOWRITE],
        needs_feature: false,
        requires_home: true,
        seed: "",
        mcp: Some(mcp_config::KILO),
    },
    Target {
        agent: "hermes",
        name: "Hermes Agent",
        home: Home::Env("HERMES_HOME", &[".hermes"]),
        file: "plugins/termada-agent-state/__init__.py",
        script_dir: None,
        shape: Shape::Plugin {
            files: &[
                (
                    "plugin.yaml",
                    include_str!("../../integrations/hermes/plugin.yaml"),
                ),
                (
                    "__init__.py",
                    include_str!("../../integrations/hermes/__init__.py"),
                ),
            ],
            enable_in: Some("config.yaml"),
        },
        hooks: &[],
        edit_tools: &[],
        plan_tools: &[],
        needs_feature: false,
        requires_home: true,
        seed: "",
        mcp: Some(mcp_config::HERMES),
    },
    Target {
        agent: "opencode",
        name: "OpenCode",
        home: Home::XdgConfig {
            env: Some("OPENCODE_CONFIG_DIR"),
            name: "opencode",
        },
        file: OPENCODE_FILES[0].0,
        script_dir: None,
        shape: Shape::OpenCode,
        hooks: &[],
        edit_tools: &[],
        plan_tools: &[TODOWRITE],
        needs_feature: false,
        requires_home: true,
        seed: "",
        mcp: Some(mcp_config::OPENCODE),
    },
];

/// Claude Code's plan tools: its to-do list, its task list (one file per
/// task), and the plan it asks to have approved.
pub(super) const CLAUDE_PLAN: &[PlanTool] = &[
    PlanTool {
        name: "TodoWrite",
        shape: PlanShape::Steps {
            list: "todos",
            text: "content",
            status: "status",
        },
    },
    claude_tasks("TaskCreate"),
    claude_tasks("TaskUpdate"),
    claude_tasks("TaskList"),
    PlanTool {
        name: "ExitPlanMode",
        shape: PlanShape::Text { field: "plan" },
    },
];

/// One of Claude Code's task tools, whose list is a folder of task files.
pub(super) const fn claude_tasks(name: &'static str) -> PlanTool {
    PlanTool {
        name,
        shape: PlanShape::TaskFiles {
            folder: "tasks",
            list_env: "CLAUDE_CODE_TASK_LIST_ID",
            text: "subject",
            status: "status",
        },
    }
}

/// Codex's plan tool, `{plan: [{step, status}]}`; Letta Code's Codex tools
/// copy it under another name.
pub(super) const UPDATE_PLAN: PlanTool = PlanTool {
    name: "update_plan",
    shape: PlanShape::Steps {
        list: "plan",
        text: "step",
        status: "status",
    },
};

/// OpenCode's to-do tool, `{todos: [{content, status}]}`, which Kilo keeps.
pub(super) const TODOWRITE: PlanTool = PlanTool {
    name: "todowrite",
    shape: PlanShape::Steps {
        list: "todos",
        text: "content",
        status: "status",
    },
};

/// Kimi's question tool, which waits on the user.
pub(super) const ASK_USER: Matcher = Matcher::Text("^AskUserQuestion$");

/// The action for hooks that only name the conversation.
pub(super) const SESSION: Option<HookAction> = Some(HookAction::Session);

/// The actions for hooks that report the state.
pub(super) const WORKING: Option<HookAction> = Some(HookAction::Working);
pub(super) const IDLE: Option<HookAction> = Some(HookAction::Idle);
pub(super) const BLOCKED: Option<HookAction> = Some(HookAction::Blocked);

/// The actions for hooks that report turns and the files written in them.
pub(super) const PROMPT: Option<HookAction> = Some(HookAction::Prompt);
pub(super) const EDITING: Option<HookAction> = Some(HookAction::Editing);
pub(super) const EDITED: Option<HookAction> = Some(HookAction::Edited);
pub(super) const STOP: Option<HookAction> = Some(HookAction::Stop);
pub(super) const FAILED: Option<HookAction> = Some(HookAction::Failed);
pub(super) const INTERRUPTED: Option<HookAction> = Some(HookAction::Interrupted);

/// [`TIMEOUT_SECS`] for agents that read milliseconds.
pub(super) const TIMEOUT_MS: u32 = 10_000;

/// Where a plugin's text lists its agent's plan tools.
pub(super) const PLAN_TOOLS_SLOT: &str = "/*@PLAN_TOOLS@*/ []";
