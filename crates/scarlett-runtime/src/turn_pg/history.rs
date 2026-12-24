use serde_json::{Map, Value, json};

use crate::pg::controller_turn_messages::{TurnScope, load_turn_messages};
use crate::pg::memory_threads::MemoryThreadError;
use crate::turn::FactoryError;
use crate::turn::state_signal::{StateSignal, signal_to_xml};
use crate::turn::thread_history::{
    ThreadHistory, rows_to_chat, select_stable_window_start, serialized_size,
};
use sqlx::PgPool;

use crate::turn_pg::rows::stored_row;

pub const PROMPT_BUDGET_BYTES: usize = 64 * 1024;
pub const PROMPT_HISTORY_ROW_LIMIT: i64 = 512;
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
        project_prompt_rows_stable(&self.rows, PROMPT_BUDGET_BYTES)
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
    let messages = crate::pg::controller_turn_messages::load_recent_turn_messages(
        pool,
        scope,
        Some(PROMPT_HISTORY_ROW_LIMIT),
    )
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

/// Byte-bounded, exchange-safe, prefix-stable prompt projection over stored turn rows.
///
/// Normalizes stored rows, repairs tool call/result pairing, and enforces
/// `budget_bytes` against final serialized chat bytes — escaping included —
/// using deterministic forward-chunked hysteresis (evicting leading chunks of
/// `budget_bytes / 2` bytes on overflow, minimum 1 exchange, never dropping the
/// final exchange if it alone fits). Because eviction jumps in chunks rather
/// than sliding by one exchange per turn, the leading prompt prefix stays
/// byte-identical across consecutive turns for provider prefix caching.
/// The full transcript stays intact for durable replay via `stored_rows`.
pub fn project_prompt_rows_stable(
    rows: &[Value],
    budget_bytes: usize,
) -> Result<Vec<Value>, FactoryError> {
    let normalized = normalize_prompt_rows(rows);
    let chat = rows_to_chat(&normalized)?;
    let repaired = repair_tool_pairing(&chat);
    enforce_serialized_budget_stable(repaired, budget_bytes)
}

/// Byte-bounded, exchange-safe prompt projection over stored turn rows.
/// Delegates to [`project_prompt_rows_stable`].
pub fn project_prompt_rows(
    rows: &[Value],
    budget_bytes: usize,
) -> Result<Vec<Value>, FactoryError> {
    project_prompt_rows_stable(rows, budget_bytes)
}

/// Drop whole leading exchanges in deterministic forward chunks so the
/// serialized chat fits `budget_bytes` while keeping the leading anchor stable
/// across consecutive turns.
///
/// `chat` begins at a user message after `repair_tool_pairing`. Each JSON array
/// `[m_0, ..., m_{k-1}]` has exact serialized size `1 + sum(len(m_j) + 1)`.
fn enforce_serialized_budget_stable(
    mut chat: Vec<Value>,
    budget_bytes: usize,
) -> Result<Vec<Value>, FactoryError> {
    let empty_chat: &[Value] = &[];
    if serialized_size(&empty_chat)? > budget_bytes {
        return Err(FactoryError::new(
            "prompt byte budget is smaller than an empty serialized chat",
        ));
    }
    if chat.is_empty() {
        return Ok(chat);
    }

    let mut exchange_starts: Vec<usize> = Vec::new();
    let mut exchange_costs: Vec<usize> = Vec::new();
    for (idx, message) in chat.iter().enumerate() {
        let message_cost = serialized_size(message)?
            .checked_add(1)
            .ok_or_else(|| FactoryError::new("serialized chat size overflow"))?;
        if idx == 0 || message.get("role").and_then(Value::as_str) == Some("user") {
            exchange_starts.push(idx);
            exchange_costs.push(message_cost);
        } else if let Some(last) = exchange_costs.last_mut() {
            *last = last
                .checked_add(message_cost)
                .ok_or_else(|| FactoryError::new("serialized chat size overflow"))?;
        }
    }

    let Some(start_exchange) = select_stable_window_start(&exchange_costs, budget_bytes, 1)? else {
        return Ok(Vec::new());
    };
    let start = exchange_starts[start_exchange];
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

    #[test]
    fn forward_chunked_hysteresis_keeps_anchor_stable_across_five_plus_turns() {
        let mut rows = Vec::new();
        for turn in 0..20 {
            let text = format!("turn-{turn:02}-{}", "a".repeat(80));
            rows.push(json!({
                "id": format!("u-{turn:02}"),
                "role": "signal",
                "type": "user",
                "createdAt": format!("2026-12-09T00:00:{turn:02}.000Z"),
                "content": {"format": 2, "parts": [{"type": "text", "text": text}]},
            }));
            rows.push(json!({
                "id": format!("a-{turn:02}"),
                "role": "assistant",
                "type": "v2",
                "createdAt": format!("2026-12-09T00:00:{turn:02}.500Z"),
                "content": {"format": 2, "parts": [{"type": "text", "text": format!("reply-{turn:02}-{}", "b".repeat(80))}]},
            }));
        }

        // Each exchange serializes to ~240 bytes; a 2400-byte budget fits ~9 exchanges
        // and evicts ~5 exchanges (~1200 bytes) per chunk drop, giving 5+ stable turns.
        let budget = 2_400;
        let mut first_drop_turn = None;
        let mut snapshots: Vec<Vec<Value>> = Vec::new();
        for exchanges in 1..=20 {
            let projected = project_prompt_rows_stable(&rows[..exchanges * 2], budget)
                .expect("stable projection succeeds");
            assert!(
                serde_json::to_string(&projected).expect("json").len() <= budget,
                "turn {exchanges} exceeded budget"
            );
            if first_drop_turn.is_none()
                && projected[0]["content"]
                    .as_str()
                    .is_some_and(|c| !c.starts_with("turn-00-"))
            {
                first_drop_turn = Some(exchanges - 1);
            }
            snapshots.push(projected);
        }

        let drop_idx = first_drop_turn.expect("budget must trigger at least one chunk drop");
        let anchor_bytes =
            serde_json::to_vec(&snapshots[drop_idx][0]).expect("anchor serializes");
        for offset in 0..5 {
            let turn_chat = &snapshots[drop_idx + offset];
            let head_bytes = serde_json::to_vec(&turn_chat[0]).expect("head serializes");
            assert_eq!(
                head_bytes, anchor_bytes,
                "messages[0] drifted at offset {offset} after chunk drop"
            );
            if offset > 0 {
                let prev = &snapshots[drop_idx + offset - 1];
                assert_eq!(
                    &turn_chat[..prev.len()],
                    prev.as_slice(),
                    "consecutive turns within a hysteresis plateau must be append-only"
                );
            }
        }
    }
}
