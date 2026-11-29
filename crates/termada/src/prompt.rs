//! `termada prompt`: show a native confirm, text, or choice dialog in the
//! attached Termada window and print the user's answer.

use anyhow::{anyhow, bail};
use clap::Args;
use termada_core::Paths;
use termada_proto::{UiPrompt, UiPromptAnswer, UiPromptKind};

use crate::client::{Client, print_json};

/// Arguments for `termada prompt`.
#[derive(Debug, Args)]
pub struct PromptArgs {
    /// Dialog heading.
    pub title: String,
    /// Optional explanatory text shown in the dialog.
    #[arg(long)]
    pub message: Option<String>,
    /// Ask a yes/no confirmation (default when neither --text nor --choice is given).
    #[arg(long, conflicts_with_all = ["text", "choice"])]
    pub confirm: bool,
    /// Ask for a line of text.
    #[arg(long, conflicts_with_all = ["confirm", "choice"])]
    pub text: bool,
    /// Initial text for `--text`.
    #[arg(long, requires = "text")]
    pub default: Option<String>,
    /// Ask the user to pick one choice; repeat for each option.
    #[arg(long, value_name = "OPTION", conflicts_with_all = ["confirm", "text"])]
    pub choice: Vec<String>,
    /// Print JSON.
    #[arg(long)]
    pub json: bool,
}

/// Runs `termada prompt`.
pub fn run(args: PromptArgs) -> anyhow::Result<()> {
    let kind = if args.text {
        UiPromptKind::Text {
            default: args.default,
        }
    } else if !args.choice.is_empty() {
        UiPromptKind::Choice {
            options: args.choice,
        }
    } else {
        UiPromptKind::Confirm
    };
    let prompt = UiPrompt {
        title: args.title,
        message: args.message,
        kind,
    };
    let mut client = Client::connect(&Paths::resolve()?)?;
    let answer = client.prompt(prompt)?;
    match answer {
        UiPromptAnswer::Confirmed(yes) => {
            if args.json {
                print_json(&serde_json::json!({
                    "kind": "confirm",
                    "confirmed": yes,
                    "cancelled": false,
                }))?;
                Ok(())
            } else {
                println!("{}", if yes { "yes" } else { "no" });
                if yes {
                    Ok(())
                } else {
                    std::process::exit(1);
                }
            }
        }
        UiPromptAnswer::Text(value) => {
            if args.json {
                print_json(&serde_json::json!({
                    "kind": "text",
                    "value": value,
                    "cancelled": false,
                }))?;
            } else {
                println!("{value}");
            }
            Ok(())
        }
        UiPromptAnswer::Choice { index, value } => {
            if args.json {
                print_json(&serde_json::json!({
                    "kind": "choice",
                    "index": index,
                    "value": value,
                    "cancelled": false,
                }))?;
            } else {
                println!("{value}");
            }
            Ok(())
        }
        UiPromptAnswer::Cancelled => {
            if args.json {
                print_json(&serde_json::json!({
                    "cancelled": true,
                }))?;
                std::process::exit(1);
            }
            bail!("{}", anyhow!("prompt cancelled"))
        }
    }
}
