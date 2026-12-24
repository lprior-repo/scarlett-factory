use serde_json::{Map, Value, json};

use crate::pg::controller_turn_messages::{TurnScope, load_turn_messages};
use crate::pg::memory_threads::MemoryThreadError;
use crate::turn::FactoryError;
use crate::turn::state_signal::{StateSignal, signal_to_xml};
use crate::turn::thread_history::{ThreadHistory, recent_chat, serialized_size};
use sqlx::PgPool;

use crate::turn_pg::rows::stored_row;

const PROMPT_BUDGET_BYTES: usize = 64 * 1024;
const INTERRUPTED_RESULT: &str = "Tool call was interrupted before its result was stored";
const FAILED_RESULT: &str = "Tool execution failed";

#[derive(Debug)]
pub struct OwnedThreadHistory {
    rows: Vec<serde_json::Value>,
}

impl OwnedThreadHistory {
    #[must_use]
    pub fn from_rows(rows: Vec<serde_json::Value>) -> Self {
        Self { rows }
    }

    #[must_use]
    pub fn rows(&self) -> &[serde_json::Value] {
        &self.rows
    }
}

impl ThreadHistory for OwnedThreadHistory {
    fn prompt_messages(&self) -> Result<Vec<serde_json::Value>, FactoryError> {
        project_prompt_rows(&self.rows, PROMPT_BUDGET_BYTES)
    }
    fn stored_rows(&self) -> Result<Vec<serde_json::Value>, FactoryError> {
        Ok(self.rows.clone())
    }
}

/// Bounded prompt projection. Full transcript reads keep using load_thread_history.
pub async fn load_prompt_history(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<OwnedThreadHistory, MemoryThreadError> {
    let messages =
        crate::pg::controller_turn_messages::load_recent_turn_messages(pool, scope, Some(128))
            .await?;
    Ok(OwnedThreadHistory {
        rows: messages.iter().map(stored_row).collect(),
    })
}

pub async fn load_thread_history(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<OwnedThreadHistory, MemoryThreadError> {
    let messages = load_turn_messages(pool, scope).await?;
    Ok(OwnedThreadHistory {
        rows: messages.iter().map(stored_row).collect(),
    })
}

/// Byte-bounded, exchange-safe prompt projection over stored turn rows.
///
/// `recent_chat` bounds work by stored-row bytes, but the emitted chat
/// re-embeds tool arguments/results as escaped JSON strings and
/// `repair_tool_pairing` can synthesize results for interrupted calls. Enforce
/// the budget again against final serialized chat bytes — escaping included —
/// by dropping whole older exchanges, never mid-exchange. The full transcript
/// stays intact for durable replay via `stored_rows`.
pub fn project_prompt_rows(
    rows: &[Value],
    budget_bytes: usize,
) -> Result<Vec<Value>, FactoryError> {
    let normalized = normalize_prompt_rows(rows);
    let chat = recent_chat(&normalized, budget_bytes)?;
    let repaired = repair_tool_pairing(&chat);
    enforce_serialized_budget(repaired, budget_bytes)
}

/// Drop whole leading exchanges until the serialized chat fits `budget_bytes`.
/// `chat` begins at a user message after `repair_tool_pairing`; the next user
/// marks the first message of the exchange to retain. Price the original array
/// once, then subtract each removed exchange, including its JSON separators.
fn enforce_serialized_budget(
    mut chat: Vec<Value>,
    budget_bytes: usize,
) -> Result<Vec<Value>, FactoryError> {
    let empty_chat: &[Value] = &[];
    if serialized_size(&empty_chat)? > budget_bytes {
        return Err(FactoryError::new(
            "prompt byte budget is smaller than an empty serialized chat",
        ));
    }

    let mut start = 0;
    let mut serialized_bytes = serialized_size(&chat)?;
    while serialized_bytes > budget_bytes {
        let Some(relative_next_user) = chat[start + 1..]
            .iter()
            .position(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        else {
            // Only the newest exchange remains and it still overflows: emit
            // nothing rather than a projection that starts mid-exchange.
            return Ok(Vec::new());
        };
        let next_user = start + relative_next_user + 1;
        let removed_bytes = chat[start..next_user]
            .iter()
            .try_fold(0usize, |total, message| {
                total
                    .checked_add(serialized_size(message)?)
                    .ok_or_else(|| FactoryError::new("serialized chat size overflow"))
            })?;
        // Removing k messages also removes k commas: the new array still has
        // its brackets but has k fewer separators than the old array.
        let removed_with_separators = removed_bytes
            .checked_add(next_user - start)
            .ok_or_else(|| FactoryError::new("serialized chat size overflow"))?;
        serialized_bytes = serialized_bytes
            .checked_sub(removed_with_separators)
            .ok_or_else(|| FactoryError::new("serialized chat size underflow"))?;
        start = next_user;
    }
    chat.drain(..start);
    Ok(chat)
}

fn normalize_prompt_rows(rows: &[Value]) -> Vec<Value> {
    let mut normalized = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(row) = normalize_prompt_row(row) {
            normalized.push(row);
        }
    }
    normalized
}

fn normalize_prompt_row(row: &Value) -> Option<Value> {
    let role = row.get("role")?.as_str()?;
    // Rows without a portable shape cannot enter the chat at all.
    row.get("content")?.get("parts")?.as_array()?;
    let mut row = row.clone();
    match role {
        "signal" | "user" => {
            // row_messages keys on (role, type); align the declared type.
            let declared = if role == "signal" { "user" } else { "text" };
            row.as_object_mut()?
                .insert("type".to_owned(), json!(declared));
            let state = state_signal(&row["content"]["metadata"]["signal"]);
            let parts = row["content"]["parts"].as_array_mut()?;
            parts.retain(|part| {
                matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("text" | "step-start")
                )
            });
            if let Some(mut signal) = state {
                for part in parts.iter_mut().filter(|part| part["type"] == "text") {
                    signal.contents = part["text"].as_str().unwrap_or_default().to_owned();
                    part["text"] = json!(signal_to_xml(&signal).ok()?);
                }
            }
        }
        "assistant" => {
            let parts = row["content"]["parts"].as_array_mut()?;
            parts.retain_mut(|part| match part.get("type").and_then(Value::as_str) {
                Some("text" | "step-start" | "error") => true,
                Some("tool-invocation") => {
                    if !tool_invocation_portable(part) {
                        return false;
                    }
                    settle_tool_invocation(part);
                    true
                }
                _ => false,
            });
        }
        _ => return None,
    }
    Some(row)
}

fn state_signal(signal: &Value) -> Option<StateSignal> {
    if signal["type"] != "state" {
        return None;
    }
    let attributes = signal["attributes"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            (key.clone(), text)
        })
        .collect();
    Some(StateSignal {
        tag_name: signal["tagName"].as_str()?.to_owned(),
        attributes,
        contents: String::new(),
    })
}

fn tool_invocation_portable(part: &Value) -> bool {
    let Some(invocation) = part.get("toolInvocation").and_then(Value::as_object) else {
        return false;
    };
    invocation
        .get("toolCallId")
        .and_then(Value::as_str)
        .is_some()
        && invocation.get("toolName").and_then(Value::as_str).is_some()
}

/// Map every tool state onto what the chat projection can emit: terminal
/// results stay, failures and pending calls become denials so each assistant
/// tool call keeps a matching tool result.
fn settle_tool_invocation(part: &mut Value) {
    let error_text = part
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| {
            part.get("toolInvocation")
                .and_then(|invocation| invocation.get("error"))
                .and_then(Value::as_str)
        })
        .map(str::to_owned);
    let Some(invocation) = part
        .get_mut("toolInvocation")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let state = invocation
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match state {
        "result" | "output-denied" => {}
        "output-error" => {
            let reason = error_text.unwrap_or_else(|| FAILED_RESULT.to_owned());
            deny_invocation(invocation, &reason);
        }
        // Pending (call/partial-call/approval-*) or unknown: the exchange was
        // interrupted before its result landed.
        _ => deny_invocation(invocation, INTERRUPTED_RESULT),
    }
}

fn deny_invocation(invocation: &mut Map<String, Value>, reason: &str) {
    invocation.insert("state".to_owned(), json!("output-denied"));
    if invocation
        .get("approval")
        .and_then(|approval| approval.get("reason"))
        .and_then(Value::as_str)
        .is_some_and(|reason| !reason.trim().is_empty())
    {
        return;
    }
    let approval = invocation
        .entry("approval".to_owned())
        .or_insert_with(|| json!({}));
    if let Some(approval) = approval.as_object_mut() {
        approval.insert("approved".to_owned(), json!(false));
        approval.insert("reason".to_owned(), json!(reason));
    }
}

/// Enforce chat-level invariants: start at a user turn, pair every tool
/// result with its assistant tool call, and give dangling calls a result.
fn repair_tool_pairing(chat: &[Value]) -> Vec<Value> {
    let Some(first_user) = chat
        .iter()
        .position(|message| message.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return Vec::new();
    };
    let mut repaired: Vec<Value> = Vec::with_capacity(chat.len() - first_user);
    let mut open: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for message in &chat[first_user..] {
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                let index = repaired.len();
                let mut assistant = message.clone();
                if let Some(calls) = assistant
                    .get_mut("tool_calls")
                    .and_then(Value::as_array_mut)
                {
                    // A repeated call stays with the message that made it first.
                    calls.retain(|call| {
                        call.get("id").and_then(Value::as_str).is_some_and(|id| {
                            let first = !open.contains_key(id);
                            if first {
                                open.insert(id.to_owned(), index);
                            }
                            first
                        })
                    });
                    // Providers refuse an empty list, and a message with nothing in it.
                    if calls.is_empty() {
                        if assistant["content"].is_null() {
                            continue;
                        }
                        if let Some(fields) = assistant.as_object_mut() {
                            fields.remove("tool_calls");
                        }
                    }
                }
                repaired.push(assistant);
            }
            Some("tool") => {
                let Some(id) = message.get("tool_call_id").and_then(Value::as_str) else {
                    continue; // unpairable result
                };
                if open.remove(id).is_some() {
                    repaired.push(message.clone());
                }
            }
            _ => repaired.push(message.clone()),
        }
    }
    let mut dangling: Vec<(usize, String)> =
        open.into_iter().map(|(id, index)| (index, id)).collect();
    dangling.sort_by_key(|&(index, _)| std::cmp::Reverse(index));
    for (index, id) in dangling {
        repaired.insert(
            index + 1,
            json!({"role": "tool", "tool_call_id": id, "content": INTERRUPTED_RESULT}),
        );
    }
    repaired
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_tool_call_never_leaves_an_empty_call_list() {
        let user = json!({"role": "user", "content": "go"});
        let call = |content: Value| json!({"role": "assistant", "content": content, "tool_calls": [{"id": "a"}]});
        let chat = [
            user.clone(),
            call(Value::Null),
            call(Value::Null),
            call(json!("still working")),
        ];
        assert_eq!(
            repair_tool_pairing(&chat),
            [
                user,
                call(Value::Null),
                json!({"role": "tool", "tool_call_id": "a", "content": INTERRUPTED_RESULT}),
                json!({"role": "assistant", "content": "still working"}),
            ]
        );
    }
}
