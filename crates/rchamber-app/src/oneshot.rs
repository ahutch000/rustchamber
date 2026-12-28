//! One-shot model completion helper.
//!
//! Some features (commit message drafting, walkthrough generation, run fusion,
//! goal evaluation) need a single answer from a model without creating a
//! user-visible conversation. This module runs that request in a temporary
//! session in the target workspace, waits for the reply, removes the session
//! again and returns the assistant text.
//!
//! Every caller must be an explicit user action or an explicitly armed loop:
//! the helper never runs in the background on its own and never hides the
//! model or provider that will be billed.

use std::time::Duration;

use rchamber_api::Client;
use rchamber_api::models::{Message, ModelRef, text_from_parts};
use serde_json::Value;

/// Default upper bound for a helper reply. Generous enough for local models,
/// short enough that a stuck request cannot hold a backend worker forever.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// How often the helper checks for the finished assistant message.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

const HELPER_TITLE: &str = "RustChamber helper";

/// Request for a single completion. A fresh temporary session is created for
/// every call and deleted afterwards.
#[derive(Clone, Debug)]
pub struct OneshotRequest {
    pub directory: String,
    pub agent: Option<String>,
    pub model: Option<ModelRef>,
    pub prompt: String,
    pub timeout: Duration,
}

impl OneshotRequest {
    pub fn new(directory: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            directory: directory.into(),
            agent: None,
            model: None,
            prompt: prompt.into(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_agent(mut self, agent: Option<String>) -> Self {
        self.agent = agent;
        self
    }

    pub fn with_model(mut self, model: Option<ModelRef>) -> Self {
        self.model = model;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// Runs one completion and returns the assistant's final text.
///
/// The temporary session is always removed, including on errors and timeouts.
pub async fn complete_once(client: &Client, request: &OneshotRequest) -> Result<String, String> {
    if request.prompt.trim().is_empty() {
        return Err("The request is empty.".into());
    }
    let mut client = client.clone();
    client.set_directory(Some(request.directory.clone()));

    let session = client
        .create_session(
            &request.directory,
            Some(HELPER_TITLE),
            request.agent.as_deref(),
            request.model.as_ref(),
            None,
        )
        .await
        .map_err(|error| format!("Could not start the helper session: {error}"))?;

    let mut result = run_completion(&client, &session.id, &request.prompt, request.timeout).await;
    if result.is_err() {
        let _ = client.interrupt(&session.id).await;
    }
    if let Err(error) = client.delete_session(&session.id).await {
        tracing::debug!("Could not remove helper session {}: {error}", session.id);
    }
    if let Ok(text) = &mut result {
        *text = text.trim().to_string();
        if text.is_empty() {
            return Err("The model returned an empty reply.".into());
        }
    }
    result
}

async fn run_completion(
    client: &Client,
    session_id: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    client
        .prompt(session_id, prompt)
        .await
        .map_err(|error| format!("Could not send the helper request: {error}"))?;

    let started = std::time::Instant::now();
    loop {
        let session = client
            .get_session(session_id)
            .await
            .map_err(|error| format!("Could not read the helper session: {error}"))?;
        let messages = client
            .list_messages(session_id, 50)
            .await
            .map_err(|error| format!("Could not read the helper reply: {error}"))?;
        match assistant_reply(&messages) {
            Ok(Reply::Done(text)) => return Ok(text),
            Ok(Reply::Failed(message)) => return Err(message),
            Ok(Reply::Pending) => {}
            Err(error) => return Err(error),
        }
        if !session.is_busy() && started.elapsed() > Duration::from_secs(2) {
            // The session went idle without a finished assistant message.
            if let Some(assistant) = last_assistant(&messages) {
                let text = text_from_parts(&assistant.content);
                if !text.trim().is_empty() {
                    return Ok(text);
                }
            }
            if let Some(message) = idle_failure(&messages) {
                return Err(message);
            }
        }
        if started.elapsed() >= timeout {
            return Err(format!(
                "The helper request timed out after {} seconds.",
                timeout.as_secs()
            ));
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

enum Reply {
    Done(String),
    Failed(String),
    Pending,
}

fn last_assistant(messages: &[Message]) -> Option<&rchamber_api::models::AssistantMessage> {
    messages.iter().rev().find_map(|message| match message {
        Message::Assistant(assistant) => Some(assistant.as_ref()),
        _ => None,
    })
}

fn assistant_reply(messages: &[Message]) -> Result<Reply, String> {
    let Some(assistant) = last_assistant(messages) else {
        return Ok(Reply::Pending);
    };
    if let Some(error) = &assistant.error {
        let message = if error.message.trim().is_empty() {
            format!("The model request failed ({}).", error.kind)
        } else {
            error.message.clone()
        };
        return Ok(Reply::Failed(message));
    }
    let finished = assistant.time.completed.is_some() || assistant.finish.is_some();
    let text = text_from_parts(&assistant.content);
    if finished {
        if text.trim().is_empty() {
            return Ok(Reply::Failed(
                "The model finished without returning any text.".into(),
            ));
        }
        return Ok(Reply::Done(text));
    }
    Ok(Reply::Pending)
}

fn idle_failure(messages: &[Message]) -> Option<String> {
    for message in messages.iter().rev() {
        match message {
            Message::Idle(idle) => {
                let payload = serde_json::to_string(idle).unwrap_or_default();
                if payload.contains("error") || payload.contains("failed") {
                    return Some("The model session ended before a reply was produced.".into());
                }
                break;
            }
            Message::Assistant(_) => break,
            _ => {}
        }
    }
    None
}

/// Extracts a JSON value from a model reply. Accepts raw JSON, fenced code
/// blocks (```` ```json ... ``` ````) and prose that contains a single JSON
/// object. Returns `None` when no valid JSON can be recovered.
pub fn json_from_reply(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    if let Some(fenced) = fenced_blocks(trimmed)
        .into_iter()
        .find_map(|block| serde_json::from_str::<Value>(block.trim()).ok())
    {
        return Some(fenced);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&trimmed[start..=end]).ok()
}

fn fenced_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("```") {
        let after_open = &rest[open + 3..];
        let body_start = after_open.find('\n').map(|index| index + 1).unwrap_or(0);
        let body = &after_open[body_start..];
        let Some(close) = body.find("```") else {
            break;
        };
        blocks.push(&body[..close]);
        rest = &body[close + 3..];
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::MessageTime;

    fn assistant(content: &str, completed: bool, finish: Option<&str>) -> Message {
        Message::Assistant(Box::new(rchamber_api::models::AssistantMessage {
            id: "msg_1".into(),
            time: MessageTime {
                created: 1.0,
                completed: completed.then_some(2.0),
                ..MessageTime::default()
            },
            agent: None,
            model: None,
            content: vec![rchamber_api::models::Part::Text(
                rchamber_api::models::TextPart {
                    text: content.into(),
                    native: None,
                },
            )],
            snapshot: None,
            finish: finish.map(str::to_string),
            raw_finish: None,
            cost: 0.0,
            tokens: None,
            error: None,
            retry: None,
        }))
    }

    #[test]
    fn pending_until_finished() {
        let messages = vec![assistant("partial", false, None)];
        assert!(matches!(assistant_reply(&messages), Ok(Reply::Pending)));
        let messages = vec![assistant("done", true, Some("stop"))];
        match assistant_reply(&messages) {
            Ok(Reply::Done(text)) => assert_eq!(text, "done"),
            _ => panic!("expected done reply"),
        }
    }

    #[test]
    fn empty_finished_reply_is_reported() {
        let messages = vec![assistant("   ", true, Some("stop"))];
        assert!(matches!(assistant_reply(&messages), Ok(Reply::Failed(_))));
    }

    #[test]
    fn json_is_recovered_from_fences_and_prose() {
        assert_eq!(
            json_from_reply("```json\n{\"a\": 1}\n```")
                .unwrap()
                .get("a")
                .unwrap()
                .as_i64(),
            Some(1)
        );
        assert_eq!(
            json_from_reply("Here you go: {\"ok\": true} thanks")
                .unwrap()
                .get("ok")
                .unwrap()
                .as_bool(),
            Some(true)
        );
        assert!(json_from_reply("no json here").is_none());
    }
}
