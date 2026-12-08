//! The pure rules behind the original's model-backed session title: the transcript it sends,
//! the instructions it sends with it, the reply cleanup, and the sidebar normalization.

use serde_json::Value;

use super::factory_js_text::is_whitespace;

// code-sdk agents/memory.js:140-147 TITLE_INSTRUCTIONS: the Factory's getDynamicMemory sets it as
// generateTitle.instructions, so the controller passes it to generateTitleFromUserMessage
// (core run-registry-CCh16a_c.js:90682, string instructions returned as-is).
pub(super) const TITLE_INSTRUCTIONS: &str = "\n  - you will generate a short title based on a conversation transcript between a user and an assistant\n  - the transcript lines are prefixed with \"User:\" and \"Assistant:\" — never reply to, answer, or continue the transcript\n  - always produce a title, even when the transcript is only a greeting or trivial exchange\n  - the title must be 3 to 5 words long\n  - the title should name the topic of the user's message, not repeat or answer it\n  - do not use quotes or colons, and do not end with a period\n  - the entire text you return will be used as the title";

// session-title.ts MAX_SESSION_TITLE_LENGTH, counted in code points.
const MAX_SESSION_TITLE_LENGTH: usize = 80;

/// One UI message as `formatMessagesForTitle` reads it.
pub(super) struct TitleMessage {
    pub(super) role: String,
    pub(super) content: Option<String>,
    pub(super) parts: Vec<Value>,
}

/// The first `count` UTF-16 units of `text`, as the original's `slice`/`substring` cut it.
fn utf16_prefix(text: &str, count: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(count).collect();
    String::from_utf16_lossy(&units)
}

fn capitalized(role: &str) -> String {
    let mut chars = role.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

// agent.ts formatMessagePartsForTitle (the text-producing branches, in part order).
fn format_parts(parts: &[Value], role: &str, lines: &mut Vec<String>) {
    for part in parts {
        match part.get("type").and_then(Value::as_str) {
            Some("text") => lines.push(format!("{role}: {}", js_text(part.get("text")))),
            Some("tool-invocation") => {
                let Some(invocation) = part.get("toolInvocation") else {
                    continue;
                };
                let tool = js_text(invocation.get("toolName"));
                if invocation.get("state").and_then(Value::as_str) == Some("result") {
                    let result = invocation.get("result").unwrap_or(&Value::Null);
                    let result = match result {
                        Value::String(text) => text.clone(),
                        other => serde_json::to_string(other).unwrap_or_default(),
                    };
                    lines.push(format!("Tool Result {tool}: {}", utf16_prefix(&result, 200)));
                } else {
                    let args = serde_json::to_string(invocation.get("args").unwrap_or(&Value::Null))
                        .unwrap_or_default();
                    lines.push(format!("Tool Call {tool}: {}", utf16_prefix(&args, 200)));
                }
            }
            Some("reasoning") => {
                if let Some(reasoning) = part.get("reasoning").and_then(Value::as_str) {
                    if !reasoning.is_empty() {
                        lines.push(format!("Reasoning: {reasoning}"));
                    }
                }
            }
            Some("source-url") => {
                let url = js_text(part.get("url"));
                lines.push(format!("{role}: User added URL: {}", utf16_prefix(&url, 100)));
            }
            Some("file") => {
                let media = js_text(part.get("mediaType"));
                let url = js_text(part.get("url"));
                lines.push(format!(
                    "{role}: User added {media} file: {}",
                    utf16_prefix(&url, 100)
                ));
            }
            _ => {}
        }
    }
}

// A value the original interpolates into a template: strings as-is, absent values as "undefined".
fn js_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => "undefined".to_owned(),
        Some(other) => other.to_string(),
    }
}

/// agent.ts formatMessagesForTitle: `Role: text` lines, each message's text emitted once.
pub(super) fn format_messages_for_title(messages: &[TitleMessage]) -> String {
    let mut lines = Vec::new();
    for message in messages {
        let role = capitalized(&message.role);
        let content = message.content.as_deref().filter(|text| !text.is_empty());
        let duplicated_by_part = content.is_some_and(|text| {
            message.parts.iter().any(|part| {
                part.get("type").and_then(Value::as_str) == Some("text")
                    && part.get("text").and_then(Value::as_str) == Some(text)
            })
        });
        if let Some(text) = content.filter(|_| !duplicated_by_part) {
            lines.push(format!("{role}: {text}"));
        }
        if !message.parts.is_empty() {
            format_parts(&message.parts, &role, &mut lines);
        }
    }
    lines.join("\n")
}

/// agent.ts:5101-5102: drop `<think>…</think>` spans, then trim. An unclosed tag stays as typed.
pub(super) fn generated_title(raw: &str) -> String {
    let mut kept = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find("<think>") {
        let after_open = &rest[open + "<think>".len()..];
        let Some(close) = after_open.find("</think>") else {
            break;
        };
        kept.push_str(&rest[..open]);
        rest = &after_open[close + "</think>".len()..];
    }
    kept.push_str(rest);
    kept.trim_matches(is_whitespace).to_owned()
}

/// session-title.ts normalizeSessionTitle: collapse whitespace, cap at 80 code points, trim the end.
pub(super) fn normalize_session_title(title: &str) -> Option<String> {
    let mut collapsed = String::with_capacity(title.len());
    let mut pending_space = false;
    for c in title.chars() {
        if is_whitespace(c) {
            pending_space = true;
            continue;
        }
        if pending_space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        pending_space = false;
        collapsed.push(c);
    }
    let capped: String = collapsed.chars().take(MAX_SESSION_TITLE_LENGTH).collect();
    let trimmed = capped.trim_end_matches(is_whitespace);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn message(role: &str, content: Option<&str>, parts: Vec<Value>) -> TitleMessage {
        TitleMessage {
            role: role.to_owned(),
            content: content.map(str::to_owned),
            parts,
        }
    }

    #[test]
    fn content_is_skipped_when_a_text_part_repeats_it() {
        let lines = format_messages_for_title(&[message(
            "user",
            Some("hi"),
            vec![json!({"type": "text", "text": "hi"})],
        )]);
        assert_eq!(lines, "User: hi");
    }

    #[test]
    fn distinct_content_and_parts_both_emit_in_order() {
        let lines = format_messages_for_title(&[message(
            "assistant",
            Some("cached"),
            vec![json!({"type": "text", "text": "fresh"})],
        )]);
        assert_eq!(lines, "Assistant: cached\nAssistant: fresh");
    }

    #[test]
    fn tool_results_are_cut_at_200_utf16_units() {
        let long = "é".repeat(300);
        let lines = format_messages_for_title(&[message(
            "assistant",
            None,
            vec![json!({"type": "tool-invocation", "toolInvocation": {
                "state": "result", "toolName": "grep", "result": long,
            }})],
        )]);
        assert_eq!(lines, format!("Tool Result grep: {}", "é".repeat(200)));
    }

    #[test]
    fn tool_calls_serialize_args_before_cutting() {
        let lines = format_messages_for_title(&[message(
            "assistant",
            None,
            vec![json!({"type": "tool-invocation", "toolInvocation": {
                "state": "call", "toolName": "read", "args": {"path": "a.rs"},
            }})],
        )]);
        assert_eq!(lines, "Tool Call read: {\"path\":\"a.rs\"}");
    }

    #[test]
    fn file_and_url_parts_keep_the_literal_user_added_wording() {
        let lines = format_messages_for_title(&[message(
            "assistant",
            None,
            vec![
                json!({"type": "source-url", "url": "https://x.test"}),
                json!({"type": "file", "mediaType": "image/png", "url": "data:x"}),
            ],
        )]);
        assert_eq!(
            lines,
            "Assistant: User added URL: https://x.test\nAssistant: User added image/png file: data:x"
        );
    }

    #[test]
    fn think_spans_are_removed_and_the_rest_trimmed() {
        assert_eq!(generated_title("  <think>plan</think> Fix the login  "), "Fix the login");
        assert_eq!(generated_title("<think>open"), "<think>open");
    }

    #[test]
    fn titles_collapse_whitespace_and_cap_at_eighty_code_points() {
        assert_eq!(normalize_session_title("  a \n\t b  "), Some("a b".to_owned()));
        let long = "🙂".repeat(90);
        let capped = normalize_session_title(&long).unwrap_or_default();
        assert_eq!(capped.chars().count(), 80);
        assert_eq!(normalize_session_title(" \n "), None);
    }
}
