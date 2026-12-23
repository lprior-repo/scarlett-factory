use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use thiserror::Error;

pub const MAX_SELECTED_MESSAGES: usize = 100;
pub const MAX_CONTEXT_MESSAGES: usize = 20;
pub const MAX_ID_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextRange {
    pub before: usize,
    pub after: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateHit {
    pub id: String,
    pub score: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalMessage {
    pub id: String,
    pub role: String,
    pub content: Value,
    pub created_at: String,
    pub thread_id: String,
    pub resource_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalThread {
    pub id: String,
    pub resource_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HydratedHit {
    pub message: CanonicalMessage,
    pub thread: CanonicalThread,
    pub before: Vec<CanonicalMessage>,
    pub after: Vec<CanonicalMessage>,
    pub score: Option<f64>,
}

#[derive(Debug, Error)]
pub enum HydrationError {
    #[error("semantic hydration input is outside the permitted bounds")]
    InvalidInput,
    #[error("canonical semantic hydration query failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("canonical semantic context row could not be decoded: {0}")]
    ContextJson(#[from] serde_json::Error),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DatabaseMessage {
    id: String,
    role: String,
    content: String,
    created_at: String,
    thread_id: String,
    resource_id: String,
}

const HYDRATE_SELECTED: &str = r#"
WITH selected AS (
    SELECT id, position
    FROM unnest($1::text[]) WITH ORDINALITY AS candidate(id, position)
)
SELECT m.id, m.role, m.content, m.thread_id AS message_thread_id,
       m."resourceId" AS resource_id,
       to_char(COALESCE(m."createdAtZ" AT TIME ZONE 'UTC', m."createdAt"),
               'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
       t.id AS owner_thread_id, t."resourceId" AS thread_resource_id, t.title AS thread_title,
       previous.messages AS before_messages, following.messages AS after_messages,
       selected.position
FROM selected
JOIN public.mastra_messages AS m
  ON m.id = selected.id
 AND m."resourceId" = $2
 AND m.role IN ('user', 'assistant')
JOIN public.mastra_threads AS t
  ON t.id = m.thread_id
 AND t."resourceId" = $2
LEFT JOIN LATERAL (
    SELECT COALESCE(
        jsonb_agg(
            jsonb_build_object(
                'id', adjacent.id,
                'role', adjacent.role,
                'content', adjacent.content,
                'createdAt', adjacent.created_at,
                'threadId', adjacent.thread_id,
                'resourceId', adjacent.resource_id
            ) ORDER BY adjacent.order_key ASC, adjacent.id ASC
        ), '[]'::jsonb
    ) AS messages
    FROM (
        SELECT context.id, context.role, context.content, context.thread_id,
               context."resourceId" AS resource_id,
               to_char(COALESCE(context."createdAtZ" AT TIME ZONE 'UTC', context."createdAt"),
                       'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
               COALESCE(context."createdAtZ" AT TIME ZONE 'UTC', context."createdAt") AS order_key
        FROM public.mastra_messages AS context
        WHERE context.thread_id = m.thread_id
          AND context."resourceId" = $2
          AND context.role IN ('user', 'assistant')
          AND (COALESCE(context."createdAtZ" AT TIME ZONE 'UTC', context."createdAt"), context.id)
              < (COALESCE(m."createdAtZ" AT TIME ZONE 'UTC', m."createdAt"), m.id)
        ORDER BY order_key DESC, context.id DESC
        LIMIT $4
    ) AS adjacent
) AS previous ON TRUE
LEFT JOIN LATERAL (
    SELECT COALESCE(
        jsonb_agg(
            jsonb_build_object(
                'id', adjacent.id,
                'role', adjacent.role,
                'content', adjacent.content,
                'createdAt', adjacent.created_at,
                'threadId', adjacent.thread_id,
                'resourceId', adjacent.resource_id
            ) ORDER BY adjacent.order_key ASC, adjacent.id ASC
        ), '[]'::jsonb
    ) AS messages
    FROM (
        SELECT context.id, context.role, context.content, context.thread_id,
               context."resourceId" AS resource_id,
               to_char(COALESCE(context."createdAtZ" AT TIME ZONE 'UTC', context."createdAt"),
                       'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
               COALESCE(context."createdAtZ" AT TIME ZONE 'UTC', context."createdAt") AS order_key
        FROM public.mastra_messages AS context
        WHERE context.thread_id = m.thread_id
          AND context."resourceId" = $2
          AND context.role IN ('user', 'assistant')
          AND (COALESCE(context."createdAtZ" AT TIME ZONE 'UTC', context."createdAt"), context.id)
              > (COALESCE(m."createdAtZ" AT TIME ZONE 'UTC', m."createdAt"), m.id)
        ORDER BY order_key ASC, context.id ASC
        LIMIT $5
    ) AS adjacent
) AS following ON TRUE
WHERE $3::text IS NULL OR m.thread_id = $3
ORDER BY selected.position
"#;

pub async fn hydrate_selected(
    pool: &PgPool,
    resource_id: &str,
    thread_id: Option<&str>,
    candidates: &[CandidateHit],
    context: ContextRange,
) -> Result<Vec<HydratedHit>, HydrationError> {
    validate_input(resource_id, thread_id, candidates, context)?;
    let mut ids = Vec::with_capacity(candidates.len());
    let mut selected = Vec::with_capacity(candidates.len());
    let mut seen = HashSet::with_capacity(candidates.len());
    for candidate in candidates {
        if seen.insert(candidate.id.as_str()) {
            ids.push(candidate.id.as_str());
            selected.push(candidate);
        }
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(HYDRATE_SELECTED)
        .bind(&ids)
        .bind(resource_id)
        .bind(thread_id)
        .bind(context.before as i64)
        .bind(context.after as i64)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            let position: i64 = row.try_get("position")?;
            let candidate_index = position
                .checked_sub(1)
                .and_then(|index| usize::try_from(index).ok())
                .ok_or(HydrationError::InvalidInput)?;
            let candidate = selected
                .get(candidate_index)
                .ok_or(HydrationError::InvalidInput)?;
            let message = canonical_message(DatabaseMessage {
                id: row.try_get("id")?,
                role: row.try_get("role")?,
                content: row.try_get("content")?,
                created_at: row.try_get("created_at")?,
                thread_id: row.try_get("message_thread_id")?,
                resource_id: row.try_get("resource_id")?,
            });
            let thread = CanonicalThread {
                id: row.try_get("owner_thread_id")?,
                resource_id: row.try_get("thread_resource_id")?,
                title: row.try_get("thread_title")?,
            };
            let before: Value = row.try_get("before_messages")?;
            let after: Value = row.try_get("after_messages")?;
            let before = visible_context(before)?;
            let after = visible_context(after)?;
            if !has_visible_text(&message.content) {
                return Ok(None);
            }
            Ok(Some(HydratedHit {
                message,
                thread,
                before,
                after,
                score: candidate.score,
            }))
        })
        .collect::<Result<Vec<_>, HydrationError>>()
        .map(|hits| hits.into_iter().flatten().collect())
}

fn validate_input(
    resource_id: &str,
    thread_id: Option<&str>,
    candidates: &[CandidateHit],
    context: ContextRange,
) -> Result<(), HydrationError> {
    let valid_id =
        |id: &str| !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control);
    if !valid_id(resource_id)
        || thread_id.is_some_and(|id| !valid_id(id))
        || candidates.len() > MAX_SELECTED_MESSAGES
        || context.before > MAX_CONTEXT_MESSAGES
        || context.after > MAX_CONTEXT_MESSAGES
        || candidates.iter().any(|candidate| {
            !valid_id(&candidate.id) || candidate.score.is_some_and(|n| !n.is_finite())
        })
    {
        return Err(HydrationError::InvalidInput);
    }
    Ok(())
}

fn canonical_message(message: DatabaseMessage) -> CanonicalMessage {
    CanonicalMessage {
        id: message.id,
        role: message.role,
        content: serde_json::from_str(&message.content)
            .unwrap_or_else(|_| Value::String(message.content)),
        created_at: message.created_at,
        thread_id: message.thread_id,
        resource_id: message.resource_id,
    }
}

fn visible_context(messages: Value) -> Result<Vec<CanonicalMessage>, HydrationError> {
    let records: Vec<DatabaseMessage> = serde_json::from_value(messages)?;
    Ok(records
        .into_iter()
        .map(canonical_message)
        .filter(|message| has_visible_text(&message.content))
        .collect())
}

fn has_visible_text(content: &Value) -> bool {
    match content {
        Value::String(text) => !text.is_empty(),
        Value::Object(content) => content
            .get("parts")
            .and_then(Value::as_array)
            .and_then(|parts| {
                parts.iter().find_map(|part| {
                    (part.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| part.get("text").and_then(Value::as_str))
                        .flatten()
                })
            })
            .is_some_and(|text| !text.is_empty()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn visible_text_requires_canonical_text_parts_or_legacy_text() {
        assert!(has_visible_text(&json!("legacy message")));
        assert!(has_visible_text(&json!({
            "format": 2,
            "parts": [
                {"type": "image", "url": "private-image"},
                {"type": "text", "text": "canonical text"}
            ]
        })));
        assert!(!has_visible_text(&json!({"format": 2, "parts": []})));
        assert!(!has_visible_text(&json!({
            "parts": [{"type": "tool-call", "text": "not user-visible"}]
        })));
        assert!(!has_visible_text(&json!(null)));
    }

    #[test]
    fn rejects_unbounded_or_nonfinite_hydration_inputs() {
        assert!(validate_input("resource", None, &[], ContextRange::default()).is_ok());
        assert!(
            validate_input(
                "resource",
                None,
                &[],
                ContextRange {
                    before: MAX_CONTEXT_MESSAGES + 1,
                    after: 0
                }
            )
            .is_err()
        );
        assert!(
            validate_input(
                "resource",
                None,
                &[CandidateHit {
                    id: "message".to_owned(),
                    score: Some(f64::NAN)
                }],
                ContextRange::default()
            )
            .is_err()
        );
        let too_many = vec![
            CandidateHit {
                id: "message".to_owned(),
                score: None
            };
            MAX_SELECTED_MESSAGES + 1
        ];
        assert!(validate_input("resource", None, &too_many, ContextRange::default()).is_err());
    }
}
