use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::postgres::PgPool;

use super::{controller_not_found, session_not_started};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component, native_json,
};

pub const BODY_LIMIT: usize = 4_718_592;

const MAX_FILE_DATA: usize = 14_680_064;
const MAX_FILES: usize = 20;
const MAX_TOTAL_DATA: usize = 29_360_128;
const CONTROLLER_ID: &str = "code";
const LOOKUP_THREAD_SQL: &str = "SELECT id FROM mastra_threads WHERE id = $1 FOR SHARE";
const LATEST_THREAD_SQL: &str = r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
        AND COALESCE(metadata, '{}'::jsonb) @> '{}'::jsonb
        AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
        ORDER BY "updatedAt" DESC, id DESC LIMIT 1 FOR SHARE"#;

pub(super) struct SteerRequest<'a> {
    pub(super) controller_id: &'a str,
    pub(super) session_id: &'a str,
    pub(super) follow_up: bool,
    pub(super) live_resource: Option<&'a str>,
    pub(super) raw_body: Option<Vec<u8>>,
    pub(super) headers: &'a HeaderMap,
}

pub(super) async fn handle(
    pool: &PgPool,
    integrations: &[&str],
    request: SteerRequest<'_>,
) -> Response {
    let SteerRequest {
        controller_id,
        session_id,
        follow_up,
        live_resource,
        raw_body,
        headers,
    } = request;
    let operation = if follow_up {
        "error queuing controller follow-up"
    } else {
        "error steering controller session"
    };
    match gate_body(raw_body.as_deref(), headers) {
        BodyGate::TooLarge => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error": "Request body too large"}),
                headers,
            );
        }
        BodyGate::Undefined => {
            let issues = schema_issues(&Body::Undefined);
            if let Some(issues) = issues {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "Invalid request body", "issues": issues}),
                    headers,
                );
            }
        }
        BodyGate::ParseError(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
                headers,
            );
        }
        BodyGate::Value(value) => {
            if let Some(issues) = schema_issues(&Body::Value(value)) {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "Invalid request body", "issues": issues}),
                    headers,
                );
            }
        }
    }
    let controller = hono_decode_component(controller_id);
    let resource =
        match guarded_session_resource_with_live(pool, session_id, integrations, live_resource)
            .await
        {
            Err(error) => {
                tracing::error!(error = %error, operation, "controller session resolution failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": operation}),
                    headers,
                );
            }
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error": "Session not found"}),
                    headers,
                );
            }
            Ok(Some(resource)) => resource,
        };
    if controller != CONTROLLER_ID {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    if live_resource.is_some() || resource != session_id {
        return native_json(StatusCode::OK, json!({"ok": true}), headers);
    }
    match resolve_cold_session(pool, session_id).await {
        Err(error) => {
            tracing::error!(error = %error, operation, "controller session resolution failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": operation}),
                headers,
            )
        }
        Ok(true) => native_json(StatusCode::OK, json!({"ok": true}), headers),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(session_id),
            headers,
        ),
    }
}

enum Body {
    Undefined,
    Value(Value),
}

enum BodyGate {
    TooLarge,
    Undefined,
    ParseError(String),
    Value(Value),
}

fn gate_body(raw: Option<&[u8]>, headers: &HeaderMap) -> BodyGate {
    let Some(raw) = raw else {
        return BodyGate::TooLarge;
    };
    let json_content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if !json_content_type {
        return BodyGate::Undefined;
    }
    let text = String::from_utf8_lossy(raw);
    if text.trim().is_empty() {
        return BodyGate::Undefined;
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => BodyGate::Value(value),
        Err(_) => BodyGate::ParseError(v8_json_error(&text)),
    }
}

fn object_fields(body: &Body) -> Option<&Map<String, Value>> {
    match body {
        Body::Undefined => None,
        Body::Value(value) => value.as_object(),
    }
}

fn schema_issues(body: &Body) -> Option<Vec<Value>> {
    let Some(fields) = object_fields(body) else {
        let received = match body {
            Body::Undefined => "undefined",
            Body::Value(value) => json_kind(value),
        };
        return Some(vec![json!({
            "field": "root",
            "message": format!("Invalid input: expected object, received {received}"),
        })]);
    };
    let mut issues: Vec<Value> = Vec::new();
    match fields.get("message") {
        None => issues.push(json!({"field": "message", "message": "Invalid input: expected string, received undefined"})),
        Some(value) if value.is_string() => {}
        Some(value) => issues.push(json!({
            "field": "message",
            "message": format!("Invalid input: expected string, received {}", json_kind(value)),
        })),
    }
    if let Some(value) = fields.get("requestContext")
        && !value.is_object()
    {
        issues.push(json!({
            "field": "requestContext",
            "message": format!("Invalid input: expected record, received {}", json_kind(value)),
        }));
    }
    if let Some(value) = fields.get("files") {
        issues.extend(files_issues(value));
    }
    (!issues.is_empty()).then_some(issues)
}

fn files_issues(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else {
        return vec![json!({
            "field": "files",
            "message": format!("Invalid input: expected array, received {}", json_kind(value)),
        })];
    };
    if items.len() > MAX_FILES {
        return vec![json!({
            "field": "files",
            "message": "Too big: expected array to have <=20 items",
        })];
    }
    let mut issues: Vec<Value> = Vec::new();
    let mut total = 0usize;
    for (index, item) in items.iter().enumerate() {
        let Some(item_fields) = item.as_object() else {
            issues.push(json!({
                "field": format!("files.{index}"),
                "message": format!("Invalid input: expected object, received {}", json_kind(item)),
            }));
            continue;
        };
        match item_fields.get("data") {
            None => {
                issues.push(json!({
                    "field": format!("files.{index}.data"),
                    "message": "Invalid input: expected string, received undefined",
                }));
                false
            }
            Some(value) if value.is_string() => {
                let len = value.as_str().map_or(0, str::len);
                if len > MAX_FILE_DATA {
                    issues.push(json!({
                        "field": format!("files.{index}.data"),
                        "message": "Too big: expected string to have <=14680064 characters",
                    }));
                    false
                } else {
                    total += len;
                    true
                }
            }
            Some(value) => {
                issues.push(json!({
                    "field": format!("files.{index}.data"),
                    "message": format!("Invalid input: expected string, received {}", json_kind(value)),
                }));
                false
            }
        };
        match item_fields.get("mediaType") {
            None => issues.push(json!({
                "field": format!("files.{index}.mediaType"),
                "message": "Invalid input: expected string, received undefined",
            })),
            Some(value) if value.is_string() => {}
            Some(value) => issues.push(json!({
                "field": format!("files.{index}.mediaType"),
                "message": format!("Invalid input: expected string, received {}", json_kind(value)),
            })),
        }
    }
    if issues.is_empty() && total > MAX_TOTAL_DATA {
        issues.push(json!({"field": "files", "message": "Total attachment size exceeds limit"}));
    }
    issues
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

async fn resolve_cold_session(pool: &PgPool, session_id: &str) -> Result<bool, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    if sqlx::query_scalar::<_, String>(LOOKUP_THREAD_SQL)
        .bind(session_id)
        .fetch_optional(&mut *connection)
        .await?
        .is_some()
    {
        return Ok(true);
    }
    let latest = sqlx::query_scalar::<_, String>(LATEST_THREAD_SQL)
        .bind(session_id)
        .fetch_optional(&mut *connection)
        .await?;
    Ok(latest.is_some())
}

struct Scanner<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn ws(&mut self) {
        while self.pos < self.text.len()
            && matches!(self.text.as_bytes()[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn at_eof(&self) -> bool {
        self.pos >= self.text.len()
    }

    fn unexpected_token(&self) -> String {
        let token = self.text[self.pos..].chars().next().unwrap_or('?');
        let chars: Vec<char> = self.text.chars().collect();
        let position = self.pos.min(chars.len());
        let message = if chars.len() <= 20 {
            format!("\"{}\"", self.text)
        } else {
            let start = position.saturating_sub(10);
            let end = (position + 10).min(chars.len());
            let context: String = chars[start..end].iter().collect();
            let mut quoted = String::with_capacity(context.len() + 7);
            if position >= 10 {
                quoted.push_str("...");
            }
            quoted.push('"');
            quoted.push_str(&context);
            quoted.push('"');
            if position + 10 < chars.len() {
                quoted.push_str("...");
            }
            quoted
        };
        format!("Unexpected token '{token}', {message} is not valid JSON")
    }

    fn value(&mut self) -> Result<(), String> {
        self.ws();
        if self.at_eof() {
            return Err("Unexpected end of JSON input".to_owned());
        }
        match self.text.as_bytes()[self.pos] {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string(),
            b'-' | b'0'..=b'9' => self.number(),
            b't' => self.literal("true"),
            b'f' => self.literal("false"),
            b'n' => self.literal("null"),
            _ => Err(self.unexpected_token()),
        }
    }

    fn literal(&mut self, expected: &str) -> Result<(), String> {
        for expected_char in expected.chars() {
            if self.at_eof() {
                return Err("Unexpected end of JSON input".to_owned());
            }
            let actual = self.text[self.pos..].chars().next().unwrap_or('\0');
            if actual != expected_char {
                return Err(self.unexpected_token());
            }
            self.pos += expected_char.len_utf8();
        }
        Ok(())
    }

    fn string(&mut self) -> Result<(), String> {
        self.pos += 1;
        loop {
            if self.at_eof() {
                return Err(format!(
                    "Unterminated string in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
            match self.text.as_bytes()[self.pos] {
                b'"' => {
                    self.pos += 1;
                    return Ok(());
                }
                b'\\' => {
                    self.pos += 1;
                    if self.at_eof() {
                        return Err(format!(
                            "Unterminated string in JSON{}",
                            position_suffix(self.text, self.pos)
                        ));
                    }
                    match self.text.as_bytes()[self.pos] {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                            self.pos += 1;
                        }
                        b'u' => {
                            self.pos += 1;
                            for _ in 0..4 {
                                if self.at_eof()
                                    || !self.text.as_bytes()[self.pos].is_ascii_hexdigit()
                                {
                                    return Err(format!(
                                        "Bad escaped character in JSON{}",
                                        position_suffix(self.text, self.pos)
                                    ));
                                }
                                self.pos += 1;
                            }
                        }
                        _ => {
                            return Err(format!(
                                "Bad escaped character in JSON{}",
                                position_suffix(self.text, self.pos)
                            ));
                        }
                    }
                }
                _ => self.pos += 1,
            }
        }
    }

    fn number(&mut self) -> Result<(), String> {
        if self.text.as_bytes()[self.pos] == b'-' {
            self.pos += 1;
            if self.at_eof() || !self.text.as_bytes()[self.pos].is_ascii_digit() {
                return Err(format!(
                    "No number after minus sign in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
        }
        if self.text.as_bytes()[self.pos] == b'0' {
            self.pos += 1;
            if !self.at_eof() && self.text.as_bytes()[self.pos].is_ascii_digit() {
                return Err(format!(
                    "Unexpected number in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
        } else {
            while !self.at_eof() && self.text.as_bytes()[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if !self.at_eof() && self.text.as_bytes()[self.pos] == b'.' {
            self.pos += 1;
            if self.at_eof() || !self.text.as_bytes()[self.pos].is_ascii_digit() {
                return Err(format!(
                    "Unterminated fractional number in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
            while !self.at_eof() && self.text.as_bytes()[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if !self.at_eof() && matches!(self.text.as_bytes()[self.pos], b'e' | b'E') {
            self.pos += 1;
            if !self.at_eof() && matches!(self.text.as_bytes()[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            if self.at_eof() || !self.text.as_bytes()[self.pos].is_ascii_digit() {
                return Err(format!(
                    "Exponent part is missing a number in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
            while !self.at_eof() && self.text.as_bytes()[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        Ok(())
    }

    fn object(&mut self) -> Result<(), String> {
        self.pos += 1;
        let mut first = true;
        loop {
            self.ws();
            if self.at_eof() {
                let message = if first {
                    "Expected property name or '}' in JSON"
                } else {
                    "Expected double-quoted property name in JSON"
                };
                return Err(format!("{message}{}", position_suffix(self.text, self.pos)));
            }
            match self.text.as_bytes()[self.pos] {
                b'}' if first => {
                    self.pos += 1;
                    return Ok(());
                }
                b'}' => {
                    return Err(format!(
                        "Expected double-quoted property name in JSON{}",
                        position_suffix(self.text, self.pos)
                    ));
                }
                b'"' => {}
                _ => {
                    return Err(format!(
                        "Expected property name or '}}' in JSON{}",
                        position_suffix(self.text, self.pos)
                    ));
                }
            }
            self.string()?;
            self.ws();
            if self.at_eof() || self.text.as_bytes()[self.pos] != b':' {
                return Err(format!(
                    "Expected ':' after property name in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
            self.pos += 1;
            self.value()?;
            self.ws();
            if self.at_eof() {
                return Err(format!(
                    "Expected ',' or '}}' after property value in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
            match self.text.as_bytes()[self.pos] {
                b',' => {
                    self.pos += 1;
                    first = false;
                }
                b'}' => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => {
                    return Err(format!(
                        "Expected ',' or '}}' after property value in JSON{}",
                        position_suffix(self.text, self.pos)
                    ));
                }
            }
        }
    }

    fn array(&mut self) -> Result<(), String> {
        self.pos += 1;
        self.ws();
        if !self.at_eof() && self.text.as_bytes()[self.pos] == b']' {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.value()?;
            self.ws();
            if self.at_eof() {
                return Err(format!(
                    "Expected ',' or ']' after array element in JSON{}",
                    position_suffix(self.text, self.pos)
                ));
            }
            match self.text.as_bytes()[self.pos] {
                b',' => {
                    self.pos += 1;
                }
                b']' => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => {
                    return Err(format!(
                        "Expected ',' or ']' after array element in JSON{}",
                        position_suffix(self.text, self.pos)
                    ));
                }
            }
        }
    }
}

fn position_suffix(text: &str, pos: usize) -> String {
    let head = &text[..pos];
    let line = head.matches('\n').count() + 1;
    let line_start = head.rfind('\n').map_or(0, |index| index + 1);
    format!(
        " at position {pos} (line {line} column {})",
        pos - line_start + 1
    )
}

fn v8_json_error(text: &str) -> String {
    let mut scanner = Scanner { text, pos: 0 };
    match scanner.value() {
        Err(message) => message,
        Ok(()) => {
            scanner.ws();
            if scanner.pos < text.len() {
                format!(
                    "Unexpected non-whitespace character after JSON{}",
                    position_suffix(text, scanner.pos)
                )
            } else {
                String::new()
            }
        }
    }
}
#[cfg(test)]
#[path = "factory-mastra-api-agent-controller-steer-tests.rs"]
mod tests;
