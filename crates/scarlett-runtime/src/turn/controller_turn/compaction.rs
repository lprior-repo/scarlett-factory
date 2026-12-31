//! In-turn compaction, so a long agent turn stops resending stale context on every round.
//!
//! Every compaction rewrites the prompt prefix and so misses the provider's cache once; it runs
//! only past the trigger and then cuts well below it. Old tool output is cleared first, which
//! costs no model call. When that is not enough the model summarizes the older rounds, asked with
//! the unchanged conversation plus one instruction so the request is served from its cache.

use std::sync::Arc;

use futures::StreamExt;
use rig_core::catalog::ModelFacts;
use rig_core::completion::Message;
use rig_memory::{CompactionSettings, find_cut_point};
use serde_json::{Value, json};

use super::{
    AsyncTurn, ControllerRoundError, EMPTY_REPLY_NOTICE, REQUEST_BYTES_PER_ESTIMATED_TOKEN,
    RequestBudget, StepFailure, estimated_request_tokens, reject_refused_completion,
};
use crate::turn::FactoryError;
use crate::turn::controller_chat::{AsyncChatReply, parse_chunk, usage_report};
use crate::turn::thread_history::{evaluate_context_budget, serialized_size, wire_message_to_rig};

/// Context size that starts a compaction on a model with a larger window. The size is the larger of
/// the provider's count and the byte estimate, because the router refuses requests by their bytes.
const TRIGGER_TOKENS: u64 = 100_000;
/// No request is sent above this byte estimate. The router refuses at about 126,000.
const REQUEST_LIMIT_TOKENS: usize = 120_000;
/// Window assumed for a model the catalog does not know.
const UNKNOWN_WINDOW_TOKENS: u64 = 128_000;
const SUMMARY_BYTES_LIMIT: usize = 64 * 1024;
const CLEARED_TOOL_RESULT: &str =
    "[Old tool output cleared to save context. Call the tool again if you need it.]";
const DROPPED_HISTORY: &str = "[The earlier conversation was dropped to save context. Inspect the current state of the files before continuing.]";
const SUMMARY_REQUEST: &str = "The conversation is about to be compacted. Do not call any tool. Reply only with a checkpoint another model can continue from: the user's request and constraints, decisions made, files read and changed with what matters in each, commands run and their results, current errors, and the exact next steps. Be concise and state only what appears above.";

#[derive(Default)]
pub(super) struct Compaction {
    pub(super) settings: CompactionSettings,
    /// A summary request that failed is not paid for again in the same turn.
    summary_failed: bool,
}

impl Compaction {
    /// The window the pressure report sees: the model's, narrowed so that compaction starts at
    /// [`TRIGGER_TOKENS`].
    fn window(&self, provider: &str, model: &str) -> u64 {
        let name = model.rsplit('/').next().unwrap_or(model);
        ModelFacts::default()
            .for_model(provider, name)
            .and_then(|spec| spec.context_window)
            .map_or(UNKNOWN_WINDOW_TOKENS, u64::from)
            .min(TRIGGER_TOKENS.saturating_add(self.settings.reserve_tokens))
    }
}

impl AsyncTurn<'_, '_, '_> {
    /// Shrinks `chat` before the next request once it passes the trigger.
    pub(super) async fn compact(
        &mut self,
        chat: &mut Vec<Value>,
        request: &mut Value,
        remaining: &mut RequestBudget,
    ) -> Result<(), ControllerRoundError> {
        let settings = self.compaction.settings;
        let tools_bytes =
            serialized_size(&self.config.tools).map_err(ControllerRoundError::Direct)?;
        let limit = REQUEST_LIMIT_TOKENS * REQUEST_BYTES_PER_ESTIMATED_TOKEN;
        let chat_limit = limit.saturating_sub(tools_bytes);
        let window = self
            .compaction
            .window(&self.config.provider, &self.config.model);
        let trigger = window.saturating_sub(settings.reserve_tokens);
        let keep = settings.keep_recent_tokens.min(trigger / 4);
        let shortened = shorten_requests(chat, chat_limit).map_err(ControllerRoundError::Direct)?;
        let (mut chat_bytes, cleared) =
            clear_until_fits(chat, chat_limit).map_err(ControllerRoundError::Direct)?;
        let cut = if chat_bytes > chat_limit {
            cut_point(chat, keep)
        } else {
            1
        };
        if cut > 1 {
            replace_history(chat, cut, DROPPED_HISTORY.to_owned());
            chat_bytes = serialized_size(chat).map_err(ControllerRoundError::Direct)?;
        }
        if shortened > 0 || cleared > 0 || cut > 1 {
            self.usage_anchor = None;
            tracing::info!(shortened, cleared, dropped = cut - 1, model = %self.config.model, "oldest context removed to fit the request limit");
        }
        let report = evaluate_context_budget(
            chat,
            &self.config.tools,
            window,
            settings,
            self.usage_anchor,
        );
        let estimated_tokens = report
            .estimated_tokens
            .max(estimated_request_tokens(chat_bytes.saturating_add(tools_bytes)) as u64);
        if !settings.should_compact(estimated_tokens, window) {
            return Ok(());
        }
        let (stale, freed) = stale_tool_results(chat, keep);
        let clearing_is_enough = estimated_tokens.saturating_sub(freed) <= trigger / 4 * 3;
        let summarized = !clearing_is_enough
            && !self.compaction.summary_failed
            && self.summarize(chat, request, remaining, keep).await?;
        if !summarized {
            // Too little to gain does not pay for the cache miss.
            if freed < trigger / 5 {
                return Ok(());
            }
            for index in stale {
                chat[index]["content"] = Value::from(CLEARED_TOOL_RESULT);
            }
        }
        self.usage_anchor = None;
        tracing::info!(
            tokens_before = estimated_tokens,
            trigger,
            summarized,
            model = %self.config.model,
            "controller turn context compacted"
        );
        Ok(())
    }

    /// Replaces the rounds before the newest `keep` tokens with the model's summary of them.
    async fn summarize(
        &mut self,
        chat: &mut Vec<Value>,
        request: &mut Value,
        remaining: &mut RequestBudget,
        keep: u64,
    ) -> Result<bool, ControllerRoundError> {
        // The summary must leave the turn a round to use it.
        if remaining.remaining_rounds < 2 {
            return Ok(false);
        }
        let cut = cut_point(chat, keep);
        let replaced: u64 = chat.iter().take(cut).skip(1).map(wire_tokens).sum();
        let window = self
            .compaction
            .window(&self.config.provider, &self.config.model);
        if replaced < window.saturating_sub(self.compaction.settings.reserve_tokens) / 5 {
            return Ok(false);
        }
        let mut messages = std::mem::take(chat);
        messages.push(json!({"role":"user","content":SUMMARY_REQUEST}));
        request["messages"] = Value::Array(messages);
        let summary = self.request_summary(request, remaining).await;
        if let Value::Array(mut messages) = request["messages"].take() {
            messages.pop();
            *chat = messages;
        }
        let Some(summary) = summary? else {
            self.compaction.summary_failed = true;
            return Ok(false);
        };
        let content = format!(
            "The earlier conversation was compacted into this summary:\n\n<summary>\n{summary}\n</summary>"
        );
        replace_history(chat, cut, content);
        Ok(true)
    }

    async fn request_summary(
        &mut self,
        request: &Value,
        remaining: &mut RequestBudget,
    ) -> Result<Option<String>, ControllerRoundError> {
        let bytes = serialized_size(request).map_err(ControllerRoundError::Direct)?;
        let budget = self
            .deps
            .sink
            .reserve_request(
                &self.config.logical_turn_id,
                *remaining,
                estimated_request_tokens(bytes),
            )
            .await
            .map_err(|error| ControllerRoundError::Persist(StepFailure::request_budget(error)))?;
        let Some(budget) = budget else {
            return Ok(None);
        };
        *remaining = budget;
        let mut chunks = match self.deps.provider.stream(request, &self.deps.cancel).await {
            Ok(AsyncChatReply::Stream(chunks)) => chunks,
            Ok(AsyncChatReply::Status { status, .. }) => {
                tracing::warn!(status, "compaction summary refused");
                return Ok(None);
            }
            Err(error) => return Ok(summary_broke(&error)),
        };
        let mut summary = String::new();
        while let Some(item) = chunks.next().await {
            let chunk = match item.and_then(reject_refused_completion) {
                Ok(chunk) => chunk,
                Err(error) => return Ok(summary_broke(&error)),
            };
            if let Some(usage) = usage_report(&chunk) {
                self.emit(json!({"type":"usage","usage":usage}))
                    .await
                    .map_err(ControllerRoundError::Direct)?;
                continue;
            }
            let delta = match parse_chunk(&chunk) {
                Ok(delta) => delta,
                Err(error) => return Ok(summary_broke(&error)),
            };
            if let Some(text) = delta.text {
                if summary.len().saturating_add(text.len()) > SUMMARY_BYTES_LIMIT {
                    return Ok(None);
                }
                summary.push_str(&text);
            }
        }
        Ok((!summary.trim().is_empty()).then_some(summary))
    }
}

fn summary_broke(error: &FactoryError) -> Option<String> {
    tracing::warn!(fault = %super::reply_fault(error), "compaction summary failed");
    None
}

fn wire_tokens(message: &Value) -> u64 {
    let content = message["content"].as_str().map_or(0, str::len);
    let arguments: usize = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|call| call["function"]["arguments"].as_str())
        .map(str::len)
        .fold(0, usize::saturating_add);
    content.saturating_add(arguments) as u64 / 4
}

/// Where the newest `keep` tokens start in `chat`, whose first message is the system prompt.
fn cut_point(chat: &[Value], keep: u64) -> usize {
    let history: Vec<Arc<Message>> = chat
        .iter()
        .skip(1)
        .map(|message| Arc::new(wire_message_to_rig(message)))
        .collect();
    find_cut_point(&history, (0, history.len()), keep, false) + 1
}

/// Replaces the messages between the system prompt and `cut` with `content`, followed by the
/// user's request when it was among them.
fn replace_history(chat: &mut Vec<Value>, cut: usize, mut content: String) {
    if let Some(latest) = latest_request(chat, cut) {
        content.push_str("\n\nLatest request, verbatim:\n");
        content.push_str(latest);
    }
    chat.splice(1..cut, [json!({"role":"user","content":content})]);
}

fn shorten_requests(chat: &mut [Value], limit: usize) -> Result<usize, FactoryError> {
    if serialized_size(&chat)? <= limit {
        return Ok(0);
    }
    let mut shortened = 0;
    for message in chat.iter_mut().filter(|message| message["role"] == "user") {
        if serialized_size(&message["content"])? <= limit / 2 {
            continue;
        }
        let Some(text) = message["content"].as_str() else {
            continue;
        };
        let head = fitting_bytes(text.chars(), limit / 6);
        let tail = text.len() - fitting_bytes(text.chars().rev(), limit / 6);
        let content = format!(
            "{}\n\n[{} bytes of this message were left out here because it is too long to read at once. Tell the user which part you could not read, and ask for it in smaller messages if you need it.]\n\n{}",
            &text[..head],
            tail - head,
            &text[tail..]
        );
        message["content"] = Value::from(content);
        shortened += 1;
    }
    Ok(shortened)
}

fn fitting_bytes(chars: impl Iterator<Item = char>, limit: usize) -> usize {
    let mut json = 0;
    chars
        .take_while(|char| {
            json += match char {
                '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
                '\0'..='\u{1f}' => 6,
                char => char.len_utf8(),
            };
            json <= limit
        })
        .map(char::len_utf8)
        .sum()
}

/// Clears tool results, oldest first and unread ones last, until `chat` serializes to at most
/// `limit` bytes. Returns the final size and how many results it cleared.
fn clear_until_fits(chat: &mut [Value], limit: usize) -> Result<(usize, usize), FactoryError> {
    let mut bytes = serialized_size(&chat)?;
    let placeholder = serialized_size(&CLEARED_TOOL_RESULT)?;
    let mut cleared = 0;
    for message in chat.iter_mut().filter(|message| message["role"] == "tool") {
        if bytes <= limit {
            break;
        }
        let content = serialized_size(&message["content"])?;
        if content > placeholder {
            message["content"] = Value::from(CLEARED_TOOL_RESULT);
            bytes -= content - placeholder;
            cleared += 1;
        }
    }
    Ok((bytes, cleared))
}

/// The tool results older than the newest `keep` tokens, and the tokens clearing them frees. The
/// results of the latest tool calls are never stale: the model has not read them yet.
fn stale_tool_results(chat: &[Value], keep: u64) -> (Vec<usize>, u64) {
    let unread = chat
        .iter()
        .rposition(|message| message["tool_calls"].is_array())
        .unwrap_or(chat.len());
    let placeholder = CLEARED_TOOL_RESULT.len() as u64 / 4;
    let mut newer = 0u64;
    let mut stale = Vec::new();
    let mut freed = 0u64;
    for (index, message) in chat.iter().enumerate().rev() {
        let tokens = wire_tokens(message);
        newer = newer.saturating_add(tokens);
        if index < unread && newer > keep && message["role"] == "tool" && tokens > placeholder {
            stale.push(index);
            freed = freed.saturating_add(tokens - placeholder);
        }
    }
    (stale, freed)
}

/// The user's newest request, when the summary replaces it.
fn latest_request(chat: &[Value], cut: usize) -> Option<&str> {
    let request = |message: &&Value| {
        message["role"] == "user" && message["content"].as_str() != Some(EMPTY_REPLY_NOTICE)
    };
    if chat.get(cut..)?.iter().any(|message| request(&message)) {
        return None;
    }
    chat.get(..cut)?.iter().rev().find(request)?["content"].as_str()
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
