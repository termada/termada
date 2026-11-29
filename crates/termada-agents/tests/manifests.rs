//! The manifest engine, ported from Herdr's `src/detect/manifest/tests.rs`
//! (Copyright Herdr contributors, Apache-2.0; see NOTICE). Rules are supplied
//! inline instead of through override files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use termada_agents::manifest::{Input, Manifest, region, validate_region_name};
use termada_agents::{Detection, all_agents, detect::manifest_source};
use termada_proto::AgentState;

fn manifest(rules: &str) -> Manifest {
    Manifest::parse(&format!("id = \"codex\"\n\n{rules}")).unwrap()
}

fn eval(m: &Manifest, screen: &str) -> Detection {
    m.evaluate(Input::screen(screen))
}

fn rejected(text: &str) -> bool {
    Manifest::parse(text).is_err()
}

#[test]
fn known_agent_no_match_defaults_to_idle_fallback() {
    let m =
        manifest("[[rules]]\nid = \"test\"\nstate = \"working\"\ncontains = [\"active-marker\"]\n");
    let d = eval(&m, "unmatched-marker");
    assert_eq!(d.state, AgentState::Idle);
    assert!(!d.visible_idle);
    assert_eq!(d.rule_id, None);
}

#[test]
fn rule_semantics_apply_gates_priority_and_line_regex() {
    let m = manifest(
        r#"
[[rules]]
id = "low_contains"
state = "idle"
priority = 1
contains = ["match"]

[[rules]]
id = "high_nested_gates"
state = "working"
priority = 10
contains = ["match"]
all = [
  { any = [{ regex = ["w[io]n"] }, { contains = ["fallback"] }] },
]
not = [
  { contains = ["blocked"] },
]

[[rules]]
id = "line_regex"
state = "blocked"
priority = 20
line_regex = ["^exact line$"]
"#,
    );
    let high = eval(&m, "match win");
    assert_eq!(high.state, AgentState::Working);
    assert_eq!(high.rule_id.as_deref(), Some("high_nested_gates"));
    let not_gate = eval(&m, "match win blocked");
    assert_eq!(not_gate.state, AgentState::Idle);
    assert_eq!(not_gate.rule_id.as_deref(), Some("low_contains"));
    let line = eval(&m, "before\nexact line\nafter");
    assert_eq!(line.state, AgentState::Blocked);
    assert_eq!(line.rule_id.as_deref(), Some("line_regex"));
}

// A synthetic terminal protocol: live controls may precede a named divider
// and an optional panel, but a newer prompt or output makes them historical.
#[test]
fn end_anchored_footer_gates_allow_only_auxiliary_tail() {
    let m = manifest(
        r#"
[[rules]]
id = "live_controls"
state = "blocked"
region = "whole_recent"
regex = ['(?i)(?:^|\n)controls:\s+(?:confirm-marker|select-marker\s+navigate-marker)\s+cancel-marker[ \t]*\n---[^\n]*(?:\npanel: \d+(?:\nrow: [^\n]+)+(?:\n… \+\d+ pending)?)?(?:\n[ \t]*)*\z']
"#,
    );
    let footer = "controls: select-marker navigate-marker cancel-marker";
    for tail in [
        "--- name",
        "--- name\npanel: 5\nrow: active\nrow: pending\nrow: pending\nrow: pending\nrow: done\n",
        "--- name\npanel: 5\nrow: active\nrow: done\n… +3 pending",
    ] {
        let live = format!("old output\n{footer}\n{tail}");
        assert_eq!(eval(&m, &live).state, AgentState::Blocked);
        for later in [
            "new output",
            "prompt:",
            "--- next\nprompt:",
            "prompt: continue…",
            "working: processing…",
            "…ordinary output",
            "finished…",
            "… +2 arbitrary words",
        ] {
            assert_eq!(
                eval(&m, &format!("{live}\n{later}")).state,
                AgentState::Idle
            );
        }
    }
    for tail in [
        "--- name\n… +2 pending",
        "--- name\nrow: active",
        "--- name\npanel: 5",
        "--- name\npanel: 5\nrow: active\n  working: processing…",
        "--- name\npanel: 5\nrow: active\n  prompt: continue…",
    ] {
        assert_eq!(
            eval(&m, &format!("{footer}\n{tail}")).state,
            AgentState::Idle
        );
    }
    for controls in [
        "controls: confirm-marker cancel-marker",
        "controls: select-marker\nnavigate-marker cancel-marker",
        "controls:\nselect-marker\nnavigate-marker\ncancel-marker",
    ] {
        assert_eq!(
            eval(&m, &format!("{controls}\n--- name")).state,
            AgentState::Blocked
        );
    }
    for controls in [
        "controls: select-marker cancel-marker",
        "controls: navigate-marker cancel-marker",
        "controls: confirm-marker",
        "controls: select-marker unrelated navigate-marker cancel-marker",
        "controls: select-marker\nprompt: navigate-marker cancel-marker",
    ] {
        let screen = format!("confirm-marker navigate-marker\n{controls}\n--- name");
        assert_eq!(eval(&m, &screen).state, AgentState::Idle);
    }
}

#[test]
fn paired_alternatives_require_complete_gates_at_bottom_buffer() {
    let m = manifest(
        r#"
[[rules]]
id = "paired"
state = "blocked"
region = "bottom_non_empty_lines(3)"
visible_blocker = true
any = [
  { all = [
    { contains = ["alpha heading"] },
    { regex = ['alpha\s+control\s*\z'] },
  ] },
  { all = [
    { contains = ["beta heading"] },
    { regex = ['beta\s+control\s*\z'] },
  ] },
]
"#,
    );
    for text in [
        "alpha heading\nalpha control",
        "beta heading\nbeta\ncontrol",
    ] {
        let d = eval(&m, text);
        assert_eq!(d.state, AgentState::Blocked);
        assert!(d.visible_blocker);
    }
    for text in [
        "alpha heading\nbeta control",
        "beta heading\nalpha control",
        "beta control",
        "beta heading",
        "beta heading\nbeta control\nnewer content",
        "beta heading\nfiller one\nfiller two\nbeta control",
    ] {
        let d = eval(&m, text);
        assert!(d.rule_id.is_none(), "{text}");
        assert!(!d.visible_blocker, "{text}");
    }
}

#[test]
fn osc_regions_use_separate_inputs_and_share_rule_priority() {
    let m = manifest(
        r#"
[[rules]]
id = "screen"
state = "idle"
priority = 10
region = "whole_recent"
visible_idle = true
contains = ["screen-marker"]

[[rules]]
id = "title"
state = "working"
priority = 20
region = "osc_title"
visible_working = true
regex = ['^title-marker$']

[[rules]]
id = "progress"
state = "blocked"
priority = 30
region = "osc_progress"
visible_blocker = true
regex = ['^progress-marker$']
"#,
    );
    for (screen, osc_title, osc_progress, state, rule) in [
        ("screen-marker", "", "", AgentState::Idle, "screen"),
        (
            "screen-marker",
            "title-marker",
            "",
            AgentState::Working,
            "title",
        ),
        (
            "screen-marker",
            "title-marker",
            "progress-marker",
            AgentState::Blocked,
            "progress",
        ),
        (
            "screen-marker title-marker progress-marker",
            "",
            "",
            AgentState::Idle,
            "screen",
        ),
    ] {
        let d = m.evaluate(Input {
            screen,
            osc_title,
            osc_progress,
        });
        assert_eq!(d.state, state);
        assert_eq!(d.rule_id.as_deref(), Some(rule));
        assert_eq!(d.visible_idle, state == AgentState::Idle);
        assert_eq!(d.visible_working, state == AgentState::Working);
        assert_eq!(d.visible_blocker, state == AgentState::Blocked);
    }
    let swapped = m.evaluate(Input {
        screen: "",
        osc_title: "progress-marker",
        osc_progress: "title-marker",
    });
    assert!(swapped.rule_id.is_none());
}

#[test]
fn skip_rule_suppresses_state_update_without_visible_state_evidence() {
    let m = manifest(
        r#"
[[rules]]
id = "activity"
state = "working"
priority = 10
visible_working = true
contains = ["activity-marker"]

[[rules]]
id = "overlay"
state = "unknown"
priority = 20
skip_state_update = true
contains = ["overlay-marker"]
"#,
    );
    let d = eval(&m, "activity-marker overlay-marker");
    assert_eq!(d.state, AgentState::Unknown);
    assert!(d.skip_state_update);
    assert_eq!(d.rule_id.as_deref(), Some("overlay"));
    assert!(!d.visible_idle && !d.visible_working && !d.visible_blocker);
}

#[test]
fn screen_regions_extract_structure_without_classifying_agent_state() {
    for (screen, spec, expected) in [
        ("old\n\nnew\n", "bottom_lines(2)", "\nnew\n"),
        (
            "before\n› input\nafter\n",
            "after_last_prompt_marker",
            "after\n",
        ),
        (
            "before\n› input\nafter\n",
            "before_current_prompt_marker",
            "before\n",
        ),
        (
            "before\n› input\nafter\n",
            "whole_recent_without_current_prompt_marker",
            "",
        ),
        (
            "no marker\n",
            "whole_recent_without_current_prompt_marker",
            "no marker\n",
        ),
        (
            "• old\n■ latest\n› input\n",
            "current_prompt_block_marker",
            "■ latest",
        ),
        (
            "• old\n■ latest\n› input\n",
            "after_current_prompt_block_marker",
            "■ latest\n› input\n",
        ),
        ("› old\n• new\n", "current_prompt_block_marker", ""),
        (
            "above\n\n───\nbody\n───\nfooter\n",
            "above_prompt_box",
            "above\n\n",
        ),
        (
            "above\n\n───\nbody\n───\nfooter\n",
            "last_non_empty_above_prompt_box",
            "above",
        ),
        (
            "above\n───\nbody\n───\nfooter\n",
            "prompt_box_body",
            "body\n",
        ),
        (
            "above\n───\nbody\n───\nfooter\n",
            "after_last_horizontal_rule",
            "footer\n",
        ),
    ] {
        assert_eq!(
            region(Input::screen(screen), spec),
            expected,
            "region={spec}"
        );
    }
}

#[test]
fn all_bundled_manifests_parse_and_validate() {
    for agent in all_agents() {
        let m = Manifest::parse(manifest_source(agent))
            .unwrap_or_else(|e| panic!("bundled manifest for {agent}: {e}"));
        assert_eq!(m.id(), agent.as_str());
    }
}

#[test]
fn manifest_validation_rejects_unknown_fields_empty_rules_invalid_regions_and_regexes() {
    let head = "id = \"codex\"\n\n[[rules]]\n";
    assert!(rejected(&format!(
        "{head}id = \"typo\"\nstate = \"working\"\ncontain = [\"Working\"]\n"
    )));
    assert!(rejected(&format!(
        "{head}id = \"empty\"\nstate = \"working\"\n"
    )));
    assert!(rejected(&format!(
        "{head}id = \"bad_region\"\nstate = \"working\"\nregion = \"after_last_promt_marker\"\ncontains = [\"Working\"]\n"
    )));
    assert!(rejected(&format!(
        "{head}id = \"bad_regex\"\nstate = \"working\"\nregex = [\"[\"]\n"
    )));
    assert!(rejected(&format!(
        "{head}id = \"bad_nested_regex\"\nstate = \"working\"\nany = [{{ line_regex = [\"[\"] }}]\n"
    )));
}

#[test]
fn manifest_validation_keeps_skip_rules_neutral() {
    let head = "id = \"codex\"\n\n[[rules]]\n";
    assert!(rejected(&format!(
        "{head}id = \"bad_skip_state\"\nstate = \"idle\"\nskip_state_update = true\ncontains = [\"menu\"]\n"
    )));
    assert!(rejected(&format!(
        "{head}id = \"bad_skip_visible\"\nstate = \"unknown\"\nskip_state_update = true\nvisible_blocker = true\ncontains = [\"menu\"]\n"
    )));
}

#[test]
fn manifest_validation_rejects_excessive_rule_count() {
    let mut text = String::from("id = \"codex\"\n");
    for i in 0..129 {
        text.push_str(&format!(
            "\n[[rules]]\nid = \"rule_{i}\"\nstate = \"idle\"\ncontains = [\"ready\"]\n"
        ));
    }
    assert!(rejected(&text));
}

#[test]
fn manifest_validation_rejects_excessive_gate_depth() {
    let text = r#"
id = "codex"

[[rules]]
id = "deep"
state = "idle"
contains = ["ready"]
all = [
  { contains = ["1"], all = [
    { contains = ["2"], all = [
      { contains = ["3"], all = [
        { contains = ["4"], all = [
          { contains = ["5"], all = [
            { contains = ["6"], all = [
              { contains = ["7"], all = [
                { contains = ["8"], all = [
                  { contains = ["9"] },
                ] },
              ] },
            ] },
          ] },
        ] },
      ] },
    ] },
  ] },
]
"#;
    assert!(rejected(text));
}

#[test]
fn manifest_validation_rejects_excessive_matchers() {
    let matchers = (0..33)
        .map(|i| format!("\"m{i}\""))
        .collect::<Vec<_>>()
        .join(", ");
    assert!(rejected(&format!(
        "id = \"codex\"\n\n[[rules]]\nid = \"many\"\nstate = \"idle\"\ncontains = [{matchers}]\n"
    )));
}

#[test]
fn bottom_non_empty_lines_uses_bottom_occurrence_for_repeated_text() {
    let content = "marker\nold\n\nmiddle\nmarker\nnew\n";
    assert_eq!(
        region(Input::screen(content), "bottom_non_empty_lines(2)"),
        "marker\nnew\n"
    );
}

#[test]
fn top_non_empty_lines_uses_top_occurrence_for_repeated_text() {
    let content = "\nmarker\nold\n\nmiddle\nmarker\nnew\n";
    assert_eq!(
        region(Input::screen(content), "top_non_empty_lines(2)"),
        "\nmarker\nold\n"
    );
}

#[test]
fn top_non_empty_lines_requires_a_canonical_positive_bounded_count() {
    let name = "top_non_empty_lines";
    assert!(validate_region_name(&format!("{name}(1)")).is_ok());
    assert!(validate_region_name(&format!("{name}({})", u16::MAX)).is_ok());
    for count in ["0", "01", "+1", "65536", "999999999999999999999999"] {
        assert!(
            validate_region_name(&format!("{name}({count})")).is_err(),
            "accepted {count}"
        );
    }
}

#[test]
fn top_non_empty_lines_requires_engine_three_when_declared() {
    assert!(rejected(
        r#"
id = "codex"
version = "1"
min_engine_version = 2

[[rules]]
id = "background"
state = "working"
region = " top_non_empty_lines(1) "
contains = ["active"]
"#
    ));
}

#[test]
fn copilot_footer_spinner_reads_working() {
    // Copilot 1.0.103 shows a turning glyph, then `Working`, in its footer.
    let copilot = all_agents()
        .into_iter()
        .find(|a| a.as_str() == "copilot")
        .map(manifest_source)
        .unwrap();
    let m = Manifest::parse(copilot).unwrap();
    for glyph in ["◎", "●", "○", "◉"] {
        let screen = format!(
            " ❯ fix it\n\n❯\n────────────\n {glyph} Working esc esc edit prompt          fake\n"
        );
        assert_eq!(eval(&m, &screen).state, AgentState::Working, "{glyph}");
    }
    // A prompt that starts with the word is not the footer.
    let typed = "❯ Working on the parser\n────────────\n                              fake\n";
    assert_eq!(eval(&m, typed).state, AgentState::Idle);
}

#[test]
fn trust_and_permission_dialogs_read_blocked() {
    // Screens of Devin 3000.11, Droid 0.249, Cursor 2026.10.22 and Qoder
    // 1.1.78 waiting on the user, and two after the answer.
    let read = |agent: &str, screen: &str| {
        let source = all_agents()
            .into_iter()
            .find(|a| a.as_str() == agent)
            .map(manifest_source)
            .unwrap();
        eval(&Manifest::parse(source).unwrap(), screen).state
    };
    let devin_trust = " ✱ Do you trust the authors of this directory?
   For security, devin should not be run in directories with untrusted content.
 /repo
 ❭ 1 Yes, trust
   2 No, exit
 ↑↓ select · ↵ confirm · esc cancel
";
    let devin_permission = "❭ Create a file named dv1.txt containing hello.
 ⏺ Writing ./dv1.txt
 └ 1 +  hello
❭ Allow  Write(/repo)
  Accept edits mode
  Bypass mode
  Deny
↑↓ select · ↵ confirm · esc cancel
";
    let droid_trust = "╭────────────────────────────────────────╮
│ Trust this folder?                     │
│                                        │
│ /repo                                  │
│                                        │
│ Droid will read, edit, and run files   │
│ in this folder.                        │
╰────────────────────────────────────────╯
> 1. Trust this folder
  2. Exit without trusting
Enter to confirm · Esc to exit
";
    let cursor_trust = "  ╭────────────────────────────────────────────────╮
  │  ⚠ Workspace Trust Required                    │
  │                                                │
  │  Do you trust the contents of this directory?  │
  │                                                │
  │    /repo                                       │
  │                                                │
  │                                                │
  │  ▶ [a] Trust this workspace                    │
  │    [q] Quit                                    │
  │                                                │
  │  Use arrow keys to navigate, Enter to select,  │
  │  or press the key shown                        │
  │                                                │
  ╰────────────────────────────────────────────────╯
";
    let qoder_trust = " Do you trust the files in this folder?
────────────────────────────────────────
 Please confirm this is your own project or from a trusted source.
 /repo
  ❯ 1. Trust folder
    2. Don't trust and exit
 ↑/↓ navigate · Enter select · Esc back
";
    for (agent, screen) in [
        ("devin", devin_trust),
        ("devin", devin_permission),
        ("droid", droid_trust),
        ("cursor", cursor_trust),
        ("qodercli", qoder_trust),
    ] {
        assert_eq!(
            read(agent, screen),
            AgentState::Blocked,
            "{agent}:\n{screen}"
        );
    }
    // The dialog box stays above Cursor's welcome after the answer.
    let cursor_trusted = "  │    [a] Trust this workspace                    │
  │    [q] Quit                                    │
  │                                                │
  │  ⏳ Trusting workspace...                      │
  │                                                │
  ╰────────────────────────────────────────────────╯
  Cursor Agent
  v2026.10.22-27dcf5f
  Tip: Use /run-everything to skip all approvals.
  → Plan, search, build anything
  Auto
  /repo · main
";
    assert_ne!(read("cursor", cursor_trusted), AgentState::Blocked);
    let devin_done = "❭ Create a file named dv1.txt containing hello.
 ✓ Wrote ./dv1.txt +1 -0
 Done.
 ⏺ /repo
─────────────────────────────── Create dv1.txt with hello ─
❭ Ask Devin to build features, fix bugs, or work on your code
───────────────────────────────────────────────────────────
SWE-1.6 Slow                    Context: 13k / 200k tokens (6%)
";
    assert_eq!(read("devin", devin_done), AgentState::Idle);
}
