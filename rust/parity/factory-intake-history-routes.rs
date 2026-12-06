//! Loopback readers for the installed IntakeRouteRoutes exception lists.

use std::borrow::Cow;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::factory_decision_query::date_millis;
use super::factory_intake_history as history;
use super::factory_js_text::is_whitespace;
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, native_json, original};

pub(super) async fn read(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if matches!(&original, Original::Comparison(_)) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        // intake-routes.js:57-77 returns Project not found for an invalid project path.
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    let org = "local";
    let headers = request.headers();
    match project_exists(&storage.pool, org, &project).await {
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Project not found"}),
                headers,
            );
        }
        Ok(true) => {}
        Err(error) => {
            eprintln!("Native intake project lookup error: {error}");
            // intake-routes.js:294-315 rethrows storage failures to the server's 500 handler.
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Internal Server Error"}),
                headers,
            );
        }
    }
    let result = if request.uri().path().ends_with("/skipped") {
        history::skipped(&storage.pool, org, &project).await
    } else {
        let (limit, cursor) = query_fields(request.uri().query().unwrap_or_default());
        let validated = match validate(limit.as_deref(), cursor.as_deref()) {
            Ok(value) => value,
            Err(Validation::Shape(errors)) => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({
                        "error": "invalid_request", "message": errors.join("; "),
                    }),
                    headers,
                );
            }
            Err(Validation::Cursor) => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({
                        "error": "invalid_intake_cursor", "message": "The cursor is not one this list returned.",
                    }),
                    headers,
                );
            }
        };
        history::not_routed(
            &storage.pool,
            org,
            &project,
            validated.limit,
            validated.cursor,
        )
        .await
    };
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        // PostgreSQL accepts several UUID spellings; let it parse the cursor key.
        // Preserve Factory's error for a syntactically bad key without retrying the read.
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("22P02") => {
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.message()}),
                headers,
            )
        }
        Err(error) => {
            eprintln!("Native intake history read error: {error}");
            // intake-routes.js:294-315 rethrows storage failures to the server's 500 handler.
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Internal Server Error"}),
                headers,
            )
        }
    }
}

fn query_fields(query: &str) -> (Option<Cow<'_, str>>, Option<Cow<'_, str>>) {
    let mut limit = None;
    let mut cursor = None;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        match query_component(name).as_ref() {
            "limit" if limit.is_none() => limit = Some(query_component(value)),
            "cursor" if cursor.is_none() => cursor = Some(query_component(value)),
            _ => {}
        }
        if limit.is_some() && cursor.is_some() {
            break;
        }
    }
    (limit, cursor)
}

// Hono decodes valid adjacent %-byte groups together. A malformed group stays literal;
// the '?' parser does not replace it with U+FFFD or reject an unrelated query field.
fn query_component(value: &str) -> Cow<'_, str> {
    let Some(mut at) = value.find(['%', '+']) else {
        return Cow::Borrowed(value);
    };
    let mut decoded = String::with_capacity(value.len());
    decoded.push_str(&value[..at]);
    let bytes = value.as_bytes();
    let mut group = Vec::new();
    while at < bytes.len() {
        match bytes[at] {
            b'+' => {
                decoded.push(' ');
                at += 1;
            }
            b'%' => {
                let start = at;
                while let Some(byte) = bytes.get(at..at + 3).and_then(percent_byte) {
                    group.push(byte);
                    at += 3;
                }
                if group.is_empty() {
                    decoded.push('%');
                    at += 1;
                } else {
                    decoded.push_str(std::str::from_utf8(&group).unwrap_or(&value[start..at]));
                    group.clear();
                }
            }
            _ => {
                let end = value[at..]
                    .find(['%', '+'])
                    .map_or(value.len(), |offset| at + offset);
                decoded.push_str(&value[at..end]);
                at = end;
            }
        }
    }
    Cow::Owned(decoded)
}

fn percent_byte(bytes: &[u8]) -> Option<u8> {
    let [b'%', high, low] = *bytes else {
        return None;
    };
    let hex = |b| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    Some(hex(high)? * 16 + hex(low)?)
}

struct Page<'a> {
    limit: u32,
    cursor: Option<(i64, &'a str)>,
}

enum Validation {
    Shape(Vec<&'static str>),
    Cursor,
}

fn validate<'a>(limit: Option<&str>, cursor: Option<&'a str>) -> Result<Page<'a>, Validation> {
    let limit = limit.map_or(50.0, coerce_number);
    let mut issues = Vec::new();
    limit_issues(limit, &mut issues);
    if let Some(cursor) = cursor {
        match cursor.chars().take(201).count() {
            0 => issues.push("cursor: Too small: expected string to have >=1 characters"),
            201 => issues.push("cursor: Too big: expected string to have <=200 characters"),
            _ => {}
        }
    }
    if !issues.is_empty() {
        return Err(Validation::Shape(issues));
    }
    let cursor = cursor.map(parse_cursor).transpose()?;
    Ok(Page {
        limit: limit as u32,
        cursor,
    })
}

fn parse_cursor(value: &str) -> Result<(i64, &str), Validation> {
    let (date, id) = value.rsplit_once('_').ok_or(Validation::Cursor)?;
    let time = date_millis(date)
        .filter(|_| !id.is_empty())
        .ok_or(Validation::Cursor)?;
    Ok((time, id))
}

fn limit_issues(value: f64, issues: &mut Vec<&'static str>) {
    if !value.is_finite() {
        issues.push(if value.is_nan() {
            "limit: Invalid input: expected number, received NaN"
        } else if value.is_sign_negative() {
            "limit: Invalid input: expected number, received -Infinity"
        } else {
            "limit: Invalid input: expected number, received Infinity"
        });
        return;
    }
    if value.fract() != 0.0 {
        issues.push("limit: Invalid input: expected int, received number");
        return;
    }
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    if value > MAX_SAFE {
        issues.push("limit: Too big: expected int to be <=9007199254740991");
    } else if value < -MAX_SAFE {
        issues.push("limit: Too small: expected int to be >=-9007199254740991");
    }
    if value < 1.0 {
        issues.push("limit: Too small: expected number to be >=1");
    } else if value > 100.0 {
        issues.push("limit: Too big: expected number to be <=100");
    }
}

fn coerce_number(value: &str) -> f64 {
    let value = value.trim_matches(is_whitespace);
    if value.is_empty() {
        return 0.0;
    }
    if let Some((base, digits)) = value.get(..2).and_then(|prefix| {
        let radix = match prefix {
            "0b" | "0B" => 2,
            "0o" | "0O" => 8,
            "0x" | "0X" => 16,
            _ => return None,
        };
        Some((radix, &value[2..]))
    }) {
        if digits.is_empty() {
            return f64::NAN;
        }
        return digits
            .chars()
            .try_fold(0.0, |acc, digit| {
                digit
                    .to_digit(base)
                    .map(|digit| acc * f64::from(base) + f64::from(digit))
            })
            .unwrap_or(f64::NAN);
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    if unsigned != "Infinity"
        && (unsigned.eq_ignore_ascii_case("inf") || unsigned.eq_ignore_ascii_case("infinity"))
    {
        return f64::NAN;
    }
    value.parse().unwrap_or(f64::NAN)
}
