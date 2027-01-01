use std::borrow::Cow;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::factory_decision_query::date_millis;
use super::factory_intake_history as history;
use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, native_json};

pub(super) async fn read(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    let org = "local";
    let headers = request.headers();
    let is_skipped = request.uri().path().ends_with("/skipped");
    let (limit, cursor) = if is_skipped {
        (None, None)
    } else {
        query_fields(request.uri().query().unwrap_or_default())
    };
    let validated = if is_skipped {
        None
    } else {
        match validate(limit.as_deref(), cursor.as_deref()) {
            Ok(value) => Some(value),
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
        }
    };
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
            tracing::error!("Native intake project lookup error: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Internal Server Error"}),
                headers,
            );
        }
    }
    let result = if let Some(validated) = validated {
        history::not_routed(
            &storage.pool,
            org,
            &project,
            validated.limit,
            validated.cursor,
        )
        .await
    } else {
        history::skipped(&storage.pool, org, &project).await
    };
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("22P02") => {
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.message()}),
                headers,
            )
        }
        Err(error) => {
            tracing::error!("Native intake history read error: {error}");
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
        .filter(|_| is_uuid(id))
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

#[cfg(test)]
mod tests {
    use super::{Page, Validation, parse_cursor, validate};

    #[test]
    fn cursor_requires_a_parseable_timestamp_and_uuid() {
        let id = "77000000-0000-4000-8000-000000000001";
        let valid = format!("2026-01-02T00:00:00.012Z_{id}");
        let (time, parsed_id) = match parse_cursor(&valid) {
            Ok(cursor) => cursor,
            Err(_) => panic!("valid cursor must parse"),
        };
        assert_eq!(time, 1_767_312_000_012);
        assert_eq!(parsed_id, id);
        assert!(matches!(
            parse_cursor("2026-01-02T00:00:00.012Z_77000000000040008000000000000001"),
            Err(Validation::Cursor)
        ));
        assert!(matches!(
            parse_cursor("2026-01-02T00:00:00.012Z_77000000-0000-4000-8000-not-a-uuid"),
            Err(Validation::Cursor)
        ));
        assert!(matches!(
            parse_cursor("not-a-date_77000000-0000-4000-8000-000000000001"),
            Err(Validation::Cursor)
        ));
    }

    #[test]
    fn pagination_limits_accept_both_boundaries() {
        let Page { limit, cursor } = match validate(Some("1"), None) {
            Ok(page) => page,
            Err(_) => panic!("minimum limit must be accepted"),
        };
        assert_eq!(limit, 1);
        assert_eq!(cursor, None);
        let Page { limit, .. } = match validate(Some("100"), None) {
            Ok(page) => page,
            Err(_) => panic!("maximum limit must be accepted"),
        };
        assert_eq!(limit, 100);
        assert!(matches!(
            validate(Some("0"), None),
            Err(Validation::Shape(_))
        ));
        assert!(matches!(
            validate(Some("101"), None),
            Err(Validation::Shape(_))
        ));
    }

    #[test]
    fn cursor_length_limit_counts_unicode_scalars() {
        let prefix = "2026-01-02T00:00:00.012Z_";
        let at_limit = format!("{prefix}{}", "a".repeat(200 - prefix.chars().count()));
        let over_limit = format!("{at_limit}a");
        assert!(matches!(
            validate(None, Some(&at_limit)),
            Err(Validation::Cursor)
        ));
        assert!(matches!(
            validate(None, Some(&over_limit)),
            Err(Validation::Shape(_))
        ));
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
