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
    if !rows.iter().any(|row| row.role == "user") {
        return None;
    }
    let mut lines = Vec::new();
    for row in rows {
        format_message_into(&mut lines, &row.content, &row.role);
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
fn format_message(raw: &str, role: &str) -> Vec<String> {
    let mut lines = Vec::new();
    format_message_into(&mut lines, raw, role);
    lines
}

fn format_message_into(lines: &mut Vec<String>, raw: &str, role: &str) {
    let role = capitalize(role);
    let content = match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(text)) => {
            lines.push(format!("{role}: {text}"));
            return;
        }
        Err(_) if !raw.is_empty() => {
            lines.push(format!("{role}: {raw}"));
            return;
        }
        Ok(content) => content,
        Err(_) => return,
    };
    let parts = content["parts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if let Some(text) = content["content"].as_str().filter(|text| !text.is_empty())
        && !parts
            .iter()
            .any(|part| part["type"] == "text" && part["text"] == text)
    {
        lines.push(format!("{role}: {text}"));
    }
    lines.extend(parts.iter().filter_map(|part| format_part(&role, part)));
}

fn format_part(role: &str, part: &Value) -> Option<String> {
    let url = || part["url"].as_str().map(|url| slice_utf16(url, 100));
    let line = match part["type"].as_str()? {
        "text" => format!("{role}: {}", part["text"].as_str()?),
        "reasoning" => format!(
            "Reasoning: {}",
            part["reasoning"].as_str().filter(|s| !s.is_empty())?
        ),
        "source-url" => format!("{role}: User added URL: {}", url()?),
        "file" => format!(
            "{role}: User added {} file: {}",
            part["mediaType"].as_str()?,
            url()?
        ),
        "tool-invocation" => {
            let call = part.get("toolInvocation")?;
            let name = call["toolName"].as_str().unwrap_or("undefined");
            let (kind, field) = if call["state"] == "result" {
                ("Result", "result")
            } else {
                ("Call", "args")
            };
            let payload = match call.get(field) {
                Some(Value::String(text)) if field == "result" => text.clone(),
                Some(value) => value.to_string(),
                None => "undefined".to_owned(),
            };
            format!("Tool {kind} {name}: {}", slice_utf16(&payload, 200))
        }
        _ => return None,
    };
    Some(line)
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
