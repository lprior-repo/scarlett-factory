use serde_json::{Map, Value, json};

use crate::pg::controller_turn_messages::{TurnScope, load_turn_messages};
use crate::pg::memory_threads::MemoryThreadError;
use crate::turn::FactoryError;
use crate::turn::thread_history::{ThreadHistory, recent_chat};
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
/// `recent_chat` drops whole older exchanges, but stored rows can carry
/// pending or failed tool invocations and shapes it refuses outright, which
/// would brick the projection for the whole thread. Normalize those rows
/// first, then repair call/result pairing on the flat chat so the projection
/// never starts mid-exchange and every tool result has a matching assistant
/// tool call. The full transcript stays intact for durable replay via
/// `stored_rows`.
pub fn project_prompt_rows(
    rows: &[Value],
    budget_bytes: usize,
) -> Result<Vec<Value>, FactoryError> {
    let normalized = normalize_prompt_rows(rows);
    let chat = recent_chat(&normalized, budget_bytes)?;
    Ok(repair_tool_pairing(&chat))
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
            let parts = row["content"]["parts"].as_array_mut()?;
            parts.retain(|part| {
                matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("text" | "step-start")
                )
            });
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
                    calls.retain(|call| {
                        call.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| open.insert(id.to_owned(), index).is_none())
                    });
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
    dangling.sort_by(|left, right| right.0.cmp(&left.0));
    for (index, id) in dangling {
        repaired.insert(
            index + 1,
            json!({"role": "tool", "tool_call_id": id, "content": INTERRUPTED_RESULT}),
        );
    }
    repaired
}
