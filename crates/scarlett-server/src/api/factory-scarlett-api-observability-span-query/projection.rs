use super::SpanQueryRequest;
use super::cursor::Cursor;
use super::planner::to_iso_ms;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sqlx::Row;
use sqlx::postgres::PgRow;
use std::collections::HashMap;

const PREVIEW_MAX_CHARS: usize = 100;

pub(super) enum ProjectionError {
    Row(sqlx::Error),
    PayloadJson,
}

pub(super) struct PageProjection {
    pub spans: Vec<Value>,
    pub next: Option<String>,
}

fn truncate_preview(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= PREVIEW_MAX_CHARS {
        return Some(trimmed.to_owned());
    }
    let mut preview: String = chars[..PREVIEW_MAX_CHARS].iter().collect();
    preview.push('\u{2026}');
    Some(preview)
}

fn last_message_text(messages: &[Value]) -> Option<String> {
    let role_of = |value: &Value| {
        value
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let is_message = |value: &Value| {
        value
            .as_object()
            .is_some_and(|obj| obj.contains_key("role"))
    };
    if !messages.iter().any(is_message) {
        return None;
    }
    let text_of = |value: &Value| -> Option<String> {
        let obj = value.as_object()?;
        match obj.get("content") {
            Some(Value::String(text)) => Some(text.clone()),
            Some(Value::Array(parts)) => {
                let texts: Vec<String> = parts
                    .iter()
                    .filter_map(|part| match part {
                        Value::String(text) => Some(text.clone()),
                        Value::Object(obj)
                            if obj.get("type").and_then(Value::as_str) == Some("text") =>
                        {
                            obj.get("text").and_then(Value::as_str).map(str::to_owned)
                        }
                        _ => None,
                    })
                    .collect();
                Some(texts.join(" "))
            }
            _ => None,
        }
    };
    messages
        .iter()
        .rev()
        .find(|message| role_of(message) == "user")
        .or_else(|| {
            messages
                .iter()
                .rev()
                .find(|message| role_of(message) != "system")
        })
        .and_then(text_of)
        .filter(|text| !text.is_empty())
}

fn preview_of_json(payload: &Value) -> Option<String> {
    match payload {
        Value::Null => None,
        Value::String(text) => truncate_preview(text),
        Value::Object(map) => {
            for key in ["text", "message"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return truncate_preview(text);
                    }
                }
            }
            if let Some(messages) = map.get("messages").and_then(Value::as_array) {
                if let Some(text) = last_message_text(messages) {
                    return truncate_preview(&text);
                }
            }
            truncate_preview(&serde_json::to_string(payload).unwrap_or_default())
        }
        Value::Array(items) => {
            if let Some(text) = last_message_text(items) {
                return truncate_preview(&text);
            }
            truncate_preview(&serde_json::to_string(payload).unwrap_or_default())
        }
        _ => truncate_preview(&serde_json::to_string(payload).unwrap_or_default()),
    }
}

fn read_preview(stored: Option<String>, payload: Option<Value>) -> Option<String> {
    if let Some(preview) = stored.as_deref().and_then(truncate_preview) {
        return Some(preview);
    }
    preview_of_json(&payload.unwrap_or(Value::Null))
}

fn text_field(row: &PgRow, name: &str) -> Result<Value, ProjectionError> {
    Ok(row
        .try_get::<Option<String>, _>(name)
        .map_err(ProjectionError::Row)?
        .map(Value::String)
        .unwrap_or(Value::Null))
}

fn number_field(row: &PgRow, name: &str) -> Result<Value, ProjectionError> {
    Ok(row
        .try_get::<Option<f64>, _>(name)
        .map_err(ProjectionError::Row)?
        .and_then(|value| serde_json::Number::from_f64(value).map(Value::Number))
        .unwrap_or(Value::Null))
}

pub(super) fn project_page(
    request: &SpanQueryRequest,
    _cursor: Option<&Cursor>,
    binding: &str,
    has_more: bool,
    page_rows: &[PgRow],
    payload_rows: &[PgRow],
) -> Result<PageProjection, ProjectionError> {
    let payload_map: HashMap<(String, String, String, String), usize> = payload_rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let key = (
                row.try_get::<Option<String>, _>("organizationId")
                    .map_err(ProjectionError::Row)?
                    .unwrap_or_default(),
                row.try_get::<Option<String>, _>("resourceId")
                    .map_err(ProjectionError::Row)?
                    .unwrap_or_default(),
                row.try_get::<String, _>("traceId")
                    .map_err(ProjectionError::Row)?,
                row.try_get::<String, _>("spanId")
                    .map_err(ProjectionError::Row)?,
            );
            Ok((key, index))
        })
        .collect::<Result<_, ProjectionError>>()?;

    let mut spans: Vec<Value> = Vec::with_capacity(page_rows.len());
    for row in page_rows {
        let trace_id: String = row.try_get("traceId").map_err(ProjectionError::Row)?;
        let span_id: String = row.try_get("spanId").map_err(ProjectionError::Row)?;
        let organization_id: Option<String> = row
            .try_get("organizationId")
            .map_err(ProjectionError::Row)?;
        let resource_id: Option<String> =
            row.try_get("resourceId").map_err(ProjectionError::Row)?;
        let key = (
            organization_id.clone().unwrap_or_default(),
            resource_id.clone().unwrap_or_default(),
            trace_id.clone(),
            span_id.clone(),
        );
        let payload_row = payload_map.get(&key).map(|index| &payload_rows[*index]);

        let parse_payload = |name: &str| -> Result<Option<Value>, ProjectionError> {
            match payload_row {
                Some(row) => {
                    let text: Option<String> = row.try_get(name).map_err(ProjectionError::Row)?;
                    match text {
                        Some(text) => Ok(Some(
                            serde_json::from_str::<Value>(&text)
                                .map_err(|_| ProjectionError::PayloadJson)?,
                        )),
                        None => Ok(None),
                    }
                }
                None => Ok(None),
            }
        };

        let stored_input: Option<String> =
            row.try_get("inputPreview").map_err(ProjectionError::Row)?;
        let stored_output: Option<String> =
            row.try_get("outputPreview").map_err(ProjectionError::Row)?;
        let stored_error: Option<String> =
            row.try_get("errorPreview").map_err(ProjectionError::Row)?;
        let input_preview = read_preview(stored_input, parse_payload("inputPayload")?);
        let output_preview = read_preview(stored_output, parse_payload("outputPayload")?);
        let error_preview = read_preview(stored_error, parse_payload("errorPayload")?);

        let model = match payload_row {
            Some(row) => row
                .try_get::<Option<String>, _>("model")
                .map_err(ProjectionError::Row)?
                .map(Value::String)
                .unwrap_or(Value::Null),
            None => Value::Null,
        };
        let provider = match payload_row {
            Some(row) => row
                .try_get::<Option<String>, _>("provider")
                .map_err(ProjectionError::Row)?
                .map(Value::String)
                .unwrap_or(Value::Null),
            None => Value::Null,
        };
        let stop_reason_context = match payload_row {
            Some(row) => {
                let text: Option<String> = row
                    .try_get("stopReasonContext")
                    .map_err(ProjectionError::Row)?;
                match text {
                    Some(text) => Some(
                        serde_json::from_str::<Value>(&text)
                            .map_err(|_| ProjectionError::PayloadJson)?,
                    ),
                    None => None,
                }
            }
            None => None,
        };

        let mut span_map = serde_json::Map::new();
        span_map.insert(
            "organizationId".to_owned(),
            organization_id.map(Value::String).unwrap_or(Value::Null),
        );
        span_map.insert(
            "resourceId".to_owned(),
            resource_id.map(Value::String).unwrap_or(Value::Null),
        );
        span_map.insert("traceId".to_owned(), Value::String(trace_id));
        span_map.insert("spanId".to_owned(), Value::String(span_id));
        span_map.insert("parentSpanId".to_owned(), text_field(row, "parentSpanId")?);
        span_map.insert("name".to_owned(), text_field(row, "name")?);
        span_map.insert("spanType".to_owned(), text_field(row, "spanType")?);
        span_map.insert("status".to_owned(), text_field(row, "status")?);
        span_map.insert(
            "startedAt".to_owned(),
            row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("startedAt")
                .map_err(ProjectionError::Row)?
                .map(to_iso_ms)
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        span_map.insert(
            "endedAt".to_owned(),
            row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("endedAt")
                .map_err(ProjectionError::Row)?
                .map(to_iso_ms)
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let duration_ms: Option<f64> = row.try_get("durationMs").map_err(ProjectionError::Row)?;
        let duration_value = match duration_ms {
            Some(duration) if duration.is_finite() && duration.fract() == 0.0 => {
                Value::Number(serde_json::Number::from(duration.round() as i64))
            }
            Some(duration) => serde_json::Number::from_f64(duration)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            None => Value::Null,
        };
        span_map.insert("durationMs".to_owned(), duration_value);
        span_map.insert("entityType".to_owned(), text_field(row, "entityType")?);
        span_map.insert("entityId".to_owned(), text_field(row, "entityId")?);
        span_map.insert("entityName".to_owned(), text_field(row, "entityName")?);
        span_map.insert(
            "entityVersionId".to_owned(),
            text_field(row, "entityVersionId")?,
        );
        span_map.insert(
            "parentEntityType".to_owned(),
            text_field(row, "parentEntityType")?,
        );
        span_map.insert(
            "parentEntityId".to_owned(),
            text_field(row, "parentEntityId")?,
        );
        span_map.insert(
            "parentEntityName".to_owned(),
            text_field(row, "parentEntityName")?,
        );
        span_map.insert(
            "parentEntityVersionId".to_owned(),
            text_field(row, "parentEntityVersionId")?,
        );
        span_map.insert(
            "rootEntityType".to_owned(),
            text_field(row, "rootEntityType")?,
        );
        span_map.insert("rootEntityId".to_owned(), text_field(row, "rootEntityId")?);
        span_map.insert(
            "rootEntityName".to_owned(),
            text_field(row, "rootEntityName")?,
        );
        span_map.insert(
            "rootEntityVersionId".to_owned(),
            text_field(row, "rootEntityVersionId")?,
        );
        span_map.insert("threadId".to_owned(), text_field(row, "threadId")?);
        span_map.insert("runId".to_owned(), text_field(row, "runId")?);
        span_map.insert("sessionId".to_owned(), text_field(row, "sessionId")?);
        span_map.insert("userId".to_owned(), text_field(row, "userId")?);
        span_map.insert("requestId".to_owned(), text_field(row, "requestId")?);
        span_map.insert("serviceName".to_owned(), text_field(row, "serviceName")?);
        span_map.insert("experimentId".to_owned(), text_field(row, "experimentId")?);
        span_map.insert("environment".to_owned(), text_field(row, "environment")?);
        span_map.insert(
            "executionSource".to_owned(),
            text_field(row, "executionSource")?,
        );
        span_map.insert("model".to_owned(), model);
        span_map.insert("provider".to_owned(), provider);
        span_map.insert(
            "inputPreview".to_owned(),
            input_preview.map(Value::String).unwrap_or(Value::Null),
        );
        span_map.insert(
            "outputPreview".to_owned(),
            output_preview.map(Value::String).unwrap_or(Value::Null),
        );
        span_map.insert(
            "errorPreview".to_owned(),
            error_preview.map(Value::String).unwrap_or(Value::Null),
        );
        span_map.insert(
            "timeToFirstChunkMs".to_owned(),
            number_field(row, "timeToFirstChunkMs")?,
        );
        span_map.insert(
            "timeToFirstTokenMs".to_owned(),
            number_field(row, "timeToFirstTokenMs")?,
        );
        span_map.insert("outcome".to_owned(), text_field(row, "outcome")?);
        span_map.insert("stopReason".to_owned(), text_field(row, "stopReason")?);
        span_map.insert(
            "stopReasonContext".to_owned(),
            stop_reason_context.unwrap_or(Value::Null),
        );
        spans.push(Value::Object(span_map));
    }

    let next = if has_more {
        let last_row = page_rows
            .last()
            .ok_or(ProjectionError::Row(sqlx::Error::RowNotFound))?;
        let sort_value: Value = match request.order_field.as_str() {
            "startedAt" | "endedAt" => Value::String(
                last_row
                    .try_get::<chrono::DateTime<chrono::Utc>, _>(request.order_field.as_str())
                    .map_err(ProjectionError::Row)?
                    .to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            ),
            "durationMs" => last_row
                .try_get::<f64, _>("durationMs")
                .map_err(ProjectionError::Row)?
                .pipe_number(),
            "timeToFirstChunkMs" | "timeToFirstTokenMs" => last_row
                .try_get::<Option<f64>, _>(request.order_field.as_str())
                .map_err(ProjectionError::Row)?
                .map(|value| value.pipe_number())
                .unwrap_or(Value::Null),
            _ => last_row
                .try_get::<Option<String>, _>(request.order_field.as_str())
                .map_err(ProjectionError::Row)?
                .map(Value::String)
                .unwrap_or(Value::Null),
        };
        let envelope = json!({
            "version": 1,
            "result": "spans",
            "binding": binding,
            "values": {
                "organizationId": last_row
                    .try_get::<Option<String>, _>("organizationId")
                    .map_err(ProjectionError::Row)?
                    .map(Value::String)
                    .unwrap_or(Value::Null),
                "resourceId": last_row
                    .try_get::<Option<String>, _>("resourceId")
                    .map_err(ProjectionError::Row)?
                    .map(Value::String)
                    .unwrap_or(Value::Null),
                "traceId": last_row.try_get::<String, _>("traceId").map_err(ProjectionError::Row)?,
                "spanId": last_row.try_get::<String, _>("spanId").map_err(ProjectionError::Row)?,
                "sortValue": sort_value,
            }
        });
        let encoded = serde_json::to_string(&envelope).map_err(|_| ProjectionError::PayloadJson)?;
        Some(URL_SAFE_NO_PAD.encode(encoded.as_bytes()))
    } else {
        None
    };

    Ok(PageProjection { spans, next })
}

trait NumberPipe {
    fn pipe_number(self) -> Value;
}

impl NumberPipe for f64 {
    fn pipe_number(self) -> Value {
        serde_json::Number::from_f64(self)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}
