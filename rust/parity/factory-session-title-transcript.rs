use serde_json::Value;
use sqlx::{FromRow, PgPool};

const TITLE_WINDOW_MESSAGES: i64 = 20;
const TRANSCRIPT_MESSAGES: &str = r#"SELECT m.role, m.content::text AS content
    FROM mastra_messages m
    JOIN mastra_threads t ON t.id = m.thread_id AND t."resourceId" = m."resourceId"
    WHERE m.thread_id = $1
    ORDER BY m."createdAt" DESC, m.id DESC
    LIMIT $2"#;

#[derive(FromRow)]
struct Message {
    role: String,
    content: String,
}

pub(super) async fn transcript(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Message>(TRANSCRIPT_MESSAGES)
        .bind(thread_id)
        .bind(TITLE_WINDOW_MESSAGES)
        .fetch_all(pool)
        .await?;
    Ok(format_transcript(&rows))
}

fn format_transcript(rows: &[Message]) -> Option<String> {
    let mut found_user = false;
    let mut lines = Vec::new();
    for row in rows {
        if row.role == "user" {
            found_user = true;
        }
        lines.extend(format_message(&row.content, &row.role));
    }
    let transcript = lines.join("\n");
    (found_user && !transcript.is_empty()).then_some(transcript)
}

fn format_message(raw: &str, role: &str) -> Vec<String> {
    let role = capitalize(role);
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(content)) => {
            let parts = content.get("parts").and_then(Value::as_array);
            let text = content.get("content").and_then(Value::as_str);
            let duplicated = text.is_some_and(|text| {
                !text.is_empty()
                    && parts.is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part.get("type").and_then(Value::as_str) == Some("text")
                                && part.get("text").and_then(Value::as_str) == Some(text)
                        })
                    })
            });
            let mut lines = Vec::new();
            if let Some(text) = text.filter(|text| !text.is_empty())
                && !duplicated
            {
                lines.push(format!("{role}: {text}"));
            }
            if let Some(parts) = parts {
                for part in parts {
                    match part.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                lines.push(format!("{role}: {text}"));
                            }
                        }
                        Some("tool-invocation") => {
                            if let Some(invocation) = part.get("toolInvocation") {
                                let name = invocation
                                    .get("toolName")
                                    .and_then(Value::as_str)
                                    .unwrap_or("undefined");
                                if invocation.get("state").and_then(Value::as_str) == Some("result")
                                {
                                    let result = invocation.get("result").map_or_else(
                                        || "undefined".to_owned(),
                                        |value| match value {
                                            Value::String(text) => text.clone(),
                                            _ => value.to_string(),
                                        },
                                    );
                                    lines.push(format!(
                                        "Tool Result {name}: {}",
                                        slice_utf16(&result, 200)
                                    ));
                                } else {
                                    let args = invocation
                                        .get("args")
                                        .map_or_else(|| "undefined".to_owned(), Value::to_string);
                                    lines.push(format!(
                                        "Tool Call {name}: {}",
                                        slice_utf16(&args, 200)
                                    ));
                                }
                            }
                        }
                        Some("reasoning") => {
                            if let Some(reasoning) = part
                                .get("reasoning")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                lines.push(format!("Reasoning: {reasoning}"));
                            }
                        }
                        Some("source-url") => {
                            if let Some(url) = part.get("url").and_then(Value::as_str) {
                                lines.push(format!(
                                    "{role}: User added URL: {}",
                                    slice_utf16(url, 100)
                                ));
                            }
                        }
                        Some("file") => {
                            if let (Some(media_type), Some(url)) = (
                                part.get("mediaType").and_then(Value::as_str),
                                part.get("url").and_then(Value::as_str),
                            ) {
                                lines.push(format!(
                                    "{role}: User added {media_type} file: {}",
                                    slice_utf16(url, 100)
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            lines
        }
        Ok(Value::String(text)) => vec![format!("{role}: {text}")],
        Err(_) if !raw.is_empty() => vec![format!("{role}: {raw}")],
        _ => Vec::new(),
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn slice_utf16(value: &str, limit: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(limit).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::{Message, format_message, format_transcript, slice_utf16};

    #[test]
    fn formats_message_content_and_supported_parts() {
        let row = Message {
            role: "user".to_owned(),
            content: r#"{"format":2,"content":"Hi","parts":[{"type":"text","text":"Hi"},{"type":"reasoning","reasoning":"Considered"},{"type":"tool-invocation","toolInvocation":{"state":"result","toolName":"lookup","result":{"value":1}}},{"type":"source-url","url":"https://example.test"},{"type":"file","mediaType":"text/plain","url":"file-token"}]}"#.to_owned(),
        };
        assert_eq!(
            format_transcript(&[row]).as_deref(),
            Some(
                "User: Hi\nReasoning: Considered\nTool Result lookup: {\"value\":1}\nUser: User added URL: https://example.test\nUser: User added text/plain file: file-token"
            )
        );
    }

    #[test]
    fn formats_calls_without_results_and_avoids_duplicate_content() {
        let raw = r#"{"format":2,"content":"Ask","parts":[{"type":"text","text":"Ask"},{"type":"tool-invocation","toolInvocation":{"state":"call","toolName":"search","args":{"q":"hello"}}}]}"#;
        assert_eq!(
            format_message(raw, "user"),
            ["User: Ask", "Tool Call search: {\"q\":\"hello\"}"]
        );
    }

    #[test]
    fn returns_none_without_a_user_message() {
        let rows = [Message {
            role: "assistant".to_owned(),
            content: r#"{"format":2,"parts":[{"type":"text","text":"hello"}]}"#.to_owned(),
        }];
        assert_eq!(format_transcript(&rows), None);
    }

    #[test]
    fn title_part_limits_count_utf16_units() {
        assert_eq!(
            slice_utf16(&"😀".repeat(101), 200).encode_utf16().count(),
            200
        );
    }
}
