//! Codex accepts a batch immediately, then sends each answer as a user input.
//! Match the question ID it puts in that reply so other questions stay open.

use super::CodexHook;
use crate::hooks::question_key;
use serde::Deserialize;
use serde_json::{Value, json};
use termada_proto::{
    AnswerBy, Question, ReportBody, RequestKind, RequestMatch, RequestOption, ResolvedHow,
};

pub(super) const TOOL: &str = "request_user_input_async";

#[derive(Deserialize)]
struct Receipt {
    accepted: bool,
}

#[derive(Deserialize)]
struct Prompt {
    title: String,
    options: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    question_item_id: String,
    question: String,
    answer: String,
}

fn matcher(hook: &CodexHook, id: &str) -> Option<RequestMatch> {
    if id.is_empty() {
        return None;
    }
    let session = hook.session_id.as_ref().filter(|id| !id.is_empty())?;
    let turn = hook.turn_id.as_ref().filter(|id| !id.is_empty())?;
    Some(RequestMatch {
        agent_session_id: Some(session.clone()),
        turn_id: Some(turn.clone()),
        tool: Some(TOOL.to_owned()),
        input_digest: Some(question_key(id)),
    })
}

pub(super) fn delivered(hook: &CodexHook) -> Option<Vec<ReportBody>> {
    let receipt = match hook.tool_response.as_ref()? {
        Value::String(text) => serde_json::from_str::<Receipt>(text).ok()?,
        value => Receipt::deserialize(value).ok()?,
    };
    if !receipt.accepted {
        return None;
    }
    let call = hook.tool_use_id.as_deref().filter(|id| !id.is_empty())?;
    let prompts = Vec::<Prompt>::deserialize(hook.tool_input.as_ref()?.get("questions")?).ok()?;
    prompts
        .into_iter()
        .enumerate()
        .map(|(index, prompt)| {
            if prompt.title.trim().is_empty()
                || prompt.options.as_ref().is_some_and(|options| {
                    options.is_empty() || options.iter().any(|label| label.trim().is_empty())
                })
            {
                return None;
            }
            let id = json!([TOOL, call, index]).to_string();
            let matcher = matcher(hook, &id)?;
            let options = prompt
                .options
                .into_iter()
                .flatten()
                .map(|label| RequestOption {
                    label,
                    description: None,
                })
                .collect();
            Some(ReportBody::Request {
                kind: RequestKind::Question,
                title: prompt.title.clone(),
                body: None,
                tool: matcher.tool.clone(),
                tool_input: None,
                questions: vec![Question {
                    id,
                    header: None,
                    text: prompt.title,
                    options,
                    multi_select: false,
                    free_text: true,
                }],
                answer_by: AnswerBy::Keys,
                matcher,
                wait_s: None,
            })
        })
        .collect()
}

/// Only a regular prompt starts a turn. A reply without matching IDs
/// cannot safely resolve any of the pane's requests.
pub(super) fn answers(hook: &CodexHook) -> Option<Vec<ReportBody>> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Replies {
        One(Reply),
        Many(Vec<Reply>),
    }

    let mut text = hook.prompt.as_deref()?.trim();
    if text.starts_with("# Context from my IDE setup:\n") {
        text = text.rsplit_once("\n## My request for Codex:\n")?.1.trim();
    }
    let content = text
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    let replies = match serde_json::from_str::<Replies>(content).ok()? {
        Replies::One(reply) => vec![reply],
        Replies::Many(replies) if !replies.is_empty() => replies,
        Replies::Many(_) => return None,
    };
    Some(
        replies
            .into_iter()
            .filter_map(|reply| {
                if reply.answer.trim().is_empty() || reply.question.trim().is_empty() {
                    return None;
                }
                Some(ReportBody::RequestResolved {
                    matcher: matcher(hook, &reply.question_item_id)?,
                    how: ResolvedHow::InAgent,
                })
            })
            .collect(),
    )
}
