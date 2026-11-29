//! Prompts an agent draws on its screen, and the check that runs before
//! Termada types an answer into one. Termada types only when the screen
//! still shows the prompt the request is about.

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;
use termada_proto::{Answer, KeyInput, Request, RequestKind};

/// A prompt from a manifest's `[[prompts]]` section (a Termada addition).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptSpec {
    /// The kind of request it answers.
    pub kind: RequestKind,
    /// Text that must all be on screen for the prompt to be showing.
    pub anchor: Vec<String>,
    /// Its choices.
    pub options: Vec<PromptOption>,
}

/// One choice on a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptOption {
    /// `allow`, `deny`, or a question's option label.
    pub answer: String,
    /// The choice's text on screen.
    pub label: String,
    /// The keys that pick it.
    pub keys: Vec<KeyInput>,
}

/// Why an answer was not typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mismatch {
    /// The prompt is not on screen.
    NoPrompt,
    /// A choice is missing from the screen, or the answer has no choice.
    OptionMissing(String),
    /// The screen shows a different command from the one asked about.
    CommandDiffers,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPrompt => f.write_str("the prompt is not on screen"),
            Self::OptionMissing(label) => write!(f, "the choice {label:?} is not on screen"),
            Self::CommandDiffers => f.write_str("the screen shows a different command"),
        }
    }
}

/// `[[prompts]]` as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawPrompt {
    kind: RawKind,
    anchor: Vec<String>,
    #[serde(default)]
    options: Vec<RawOption>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawKind {
    Permission,
    Question,
    Plan,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOption {
    answer: String,
    label: String,
    keys: Vec<String>,
}

impl RawPrompt {
    /// Validates the prompt: it needs an anchor and choices whose keys are
    /// key names `termada pane send-keys` takes (`y`, `Enter`, `S-Tab`).
    pub(crate) fn into_spec(self) -> Result<PromptSpec, String> {
        if self.anchor.iter().all(|a| normalize(a).is_empty()) {
            return Err("a prompt needs a non-empty anchor".into());
        }
        if self.options.is_empty() {
            return Err("a prompt needs at least one option".into());
        }
        let options = self
            .options
            .into_iter()
            .map(|o| {
                if o.keys.is_empty() {
                    return Err(format!("option {:?} has no keys", o.label));
                }
                let keys = o
                    .keys
                    .iter()
                    .map(|k| KeyInput::from_str(k))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("option {:?}: {e}", o.label))?;
                Ok(PromptOption {
                    answer: o.answer,
                    label: o.label,
                    keys,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(PromptSpec {
            kind: match self.kind {
                RawKind::Permission => RequestKind::Permission,
                RawKind::Question => RequestKind::Question,
                RawKind::Plan => RequestKind::Plan,
            },
            anchor: self.anchor,
            options,
        })
    }
}

/// Screen text with box-drawing characters dropped and runs of whitespace
/// made one space.
pub fn normalize(text: &str) -> String {
    text.chars()
        .map(|c| if is_box(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Box drawing (U+2500 to U+257F), which covers `│╭╮╰╯`.
fn is_box(c: char) -> bool {
    ('\u{2500}'..='\u{257f}').contains(&c)
}

/// Text with box drawing and all whitespace gone, so a command wrapped
/// across rows reads as one.
fn squeezed(text: &str) -> String {
    text.chars()
        .filter(|c| !is_box(*c) && !c.is_whitespace())
        .collect()
}

/// True while the screen shows every anchor of `prompt`.
pub fn shows(screen: &str, prompt: &PromptSpec) -> bool {
    let screen = normalize(screen);
    prompt.anchor.iter().all(|a| screen.contains(&normalize(a)))
}

/// The keys that type `answer` into `prompt`, once the screen shows the
/// prompt, every one of its choices, and the command `request` asks about.
pub fn check(
    screen: &str,
    prompt: &PromptSpec,
    request: &Request,
    answer: &Answer,
) -> Result<Vec<KeyInput>, Mismatch> {
    if !shows(screen, prompt) {
        return Err(Mismatch::NoPrompt);
    }
    let text = normalize(screen);
    if let Some(missing) = prompt
        .options
        .iter()
        .find(|o| !text.contains(&normalize(&o.label)))
    {
        return Err(Mismatch::OptionMissing(missing.label.clone()));
    }
    let command = request
        .tool_input
        .as_deref()
        .and_then(|i| serde_json::from_str::<serde_json::Value>(i).ok())
        .and_then(|v| v.get("command").and_then(|c| c.as_str()).map(squeezed));
    if let Some(command) = command
        && !squeezed(screen).contains(&command)
    {
        return Err(Mismatch::CommandDiffers);
    }
    let wanted = match answer {
        Answer::Allow => "allow".to_owned(),
        Answer::Deny { .. } => "deny".to_owned(),
        // One choice for one question is all a keypress can give.
        Answer::Answers(answers) => match answers.as_slice() {
            [one] => match (one.chosen.as_slice(), &one.text) {
                ([label], None) => label.clone(),
                _ => return Err(Mismatch::OptionMissing(one.joined())),
            },
            _ => return Err(Mismatch::OptionMissing(String::new())),
        },
    };
    prompt
        .options
        .iter()
        .find(|o| o.answer == wanted)
        .map(|o| o.keys.clone())
        .ok_or(Mismatch::OptionMissing(wanted))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use termada_proto::{
        Answer, AnswerBy, KeyCode, KeyInput, Mods, PaneId, Request, RequestId, RequestKind,
        RequestMatch, RequestStatus, SessionId,
    };

    use super::*;

    const MANIFEST: &str = r#"
id = "codex"

[[rules]]
id = "idle"
state = "idle"
contains = ["›"]

[[prompts]]
kind = "permission"
anchor = ["Allow command?"]

[[prompts.options]]
answer = "allow"
label = "Yes, proceed"
keys = ["y"]

[[prompts.options]]
answer = "deny"
label = "No, tell Codex what to do"
keys = ["Escape"]
"#;

    fn spec() -> PromptSpec {
        let manifest = crate::Manifest::parse(MANIFEST).unwrap();
        manifest.prompt(RequestKind::Permission).unwrap().clone()
    }

    fn request(command: &str) -> Request {
        Request {
            id: RequestId::new(),
            pane: PaneId::new(),
            session: SessionId::new(),
            agent: Some("codex".into()),
            kind: RequestKind::Permission,
            title: format!("Bash: {command}"),
            body: None,
            tool: Some("Bash".into()),
            tool_input: Some(serde_json::json!({ "command": command }).to_string()),
            questions: Vec::new(),
            answer_by: AnswerBy::Keys,
            matcher: RequestMatch::default(),
            status: RequestStatus::Answering,
            resolution: None,
            opened_ms: 0,
            hold_until_ms: None,
        }
    }

    const SCREEN: &str = "\
╭──────────────────────────────────────╮
│  Allow   command?                    │
│                                      │
│  $ cargo   test --workspace          │
│                                      │
│  › Yes, proceed                      │
│    No, tell Codex what to do         │
╰──────────────────────────────────────╯
";

    #[test]
    fn match_ignores_boxes_and_spacing() {
        let keys = check(
            SCREEN,
            &spec(),
            &request("cargo test --workspace"),
            &Answer::Allow,
        )
        .unwrap();
        assert_eq!(keys, [KeyInput::new(KeyCode::Char('y'), Mods::NONE)]);
        let keys = check(
            SCREEN,
            &spec(),
            &request("cargo test --workspace"),
            &Answer::Deny { message: None },
        )
        .unwrap();
        assert_eq!(keys, [KeyInput::new(KeyCode::Esc, Mods::NONE)]);
        assert!(shows(SCREEN, &spec()));
    }

    #[test]
    fn mismatch_names_the_missing_option() {
        let cut = SCREEN.replace("No, tell Codex what to do", "");
        assert_eq!(
            check(
                &cut,
                &spec(),
                &request("cargo test --workspace"),
                &Answer::Allow
            ),
            Err(Mismatch::OptionMissing("No, tell Codex what to do".into()))
        );
        let gone = "$ cargo test --workspace\nrunning 3 tests\n";
        assert_eq!(
            check(
                gone,
                &spec(),
                &request("cargo test --workspace"),
                &Answer::Allow
            ),
            Err(Mismatch::NoPrompt)
        );
        assert!(!shows(gone, &spec()));
    }

    #[test]
    fn command_must_match_tool_input() {
        assert_eq!(
            check(SCREEN, &spec(), &request("rm -rf target"), &Answer::Allow),
            Err(Mismatch::CommandDiffers)
        );
        // A long command wrapped across rows of the box still matches.
        let wrapped = SCREEN.replace(
            "│  $ cargo   test --workspace          │",
            "│  $ cargo test --work                 │\n│  space                               │",
        );
        assert!(
            check(
                &wrapped,
                &spec(),
                &request("cargo test --workspace"),
                &Answer::Allow
            )
            .is_ok()
        );
    }
}
