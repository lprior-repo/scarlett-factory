//! Read-only refusals for revision-checked board removal in the quiescent lab.
//! Successful deletes stay with the service that owns the compiled board cache and audits.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_intake_rules::{DEFAULT_INTAKE_ROUTE_KEYS, project_not_found_body};
use super::factory_metrics_storage::split_migration_pending_on;
use super::factory_projects::is_uuid;

const WORK_KEY: &str = "work";
const REVIEW_KEY: &str = "review";
/// `Number.MAX_SAFE_INTEGER`, the bound of zod's `z.coerce.number().int()`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const WORK_DELETE_MESSAGE: &str =
    "Board \"work\" is defined in code and can't be deleted; reset it to its default instead.";

const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const BOARD_REVISION: &str = "SELECT revision::bigint FROM factory_boards \
    WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3";

// Occupancy first assembles the whole collection, which can throw on an orphan.
const CENSUS: &str = "SELECT COUNT(*) FILTER (WHERE b.board = $3), \
    COALESCE(bool_or(w.id IS NULL OR b.board = 'review'), false) \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2";

// Even a stale revision would first seed missing defaults. Do not skip those writes.
const INTAKE_READY: &str = "SELECT EXISTS (SELECT 1 FROM factory_intake_route_locks \
    WHERE org_id = $1 AND factory_project_id = $2 AND jsonb_typeof(seeded_defaults::jsonb) = 'array' \
        AND seeded_defaults::jsonb ?& $3)";

pub(super) struct Refusal {
    pub status: StatusCode,
    pub body: Value,
}

fn refuse(status: StatusCode, body: Value) -> Option<Refusal> {
    Some(Refusal { status, body })
}

/// The caller authenticates the local organization administrator before invoking this.
pub(super) async fn refusal(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
    expected_revision: Option<&str>,
) -> Result<Option<Refusal>, sqlx::Error> {
    if !is_uuid(project_id) {
        return Ok(refuse(StatusCode::NOT_FOUND, project_not_found_body()));
    }
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        // The project lookup uses UUID, but the vendor scopes the board by the raw text.
        return Ok(None);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let project_exists: bool = sqlx::query_scalar(PROJECT_EXISTS)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !project_exists {
        return Ok(refuse(StatusCode::NOT_FOUND, project_not_found_body()));
    }
    if !valid_board_key(board_key) {
        return Ok(refuse(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found"}),
        ));
    }
    if board_key == REVIEW_KEY {
        return Ok(None);
    }
    if board_key == WORK_KEY {
        return Ok(refuse(
            StatusCode::CONFLICT,
            json!({"error":"code_board","message":WORK_DELETE_MESSAGE}),
        ));
    }
    let expected = match parse_expected_revision(expected_revision) {
        Ok(revision) => revision,
        Err(message) => {
            return Ok(refuse(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"error":"invalid_request","message":message}),
            ));
        }
    };
    let Some(current): Option<i64> = sqlx::query_scalar(BOARD_REVISION)
        .bind(org_id)
        .bind(project_id)
        .bind(board_key)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(refuse(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found","message":format!("Board \"{board_key}\" does not exist.")}),
        ));
    };
    if split_migration_pending_on(&mut tx, org_id, project_id).await? {
        return Ok(None);
    }
    let (cards, unsupported): (i64, bool) = sqlx::query_as(CENSUS)
        .bind(org_id)
        .bind(project_id)
        .bind(board_key)
        .fetch_one(&mut *tx)
        .await?;
    if unsupported {
        return Ok(None);
    }
    if cards > 0 {
        return Ok(refuse(
            StatusCode::CONFLICT,
            json!({
                "error":"board_in_use",
                "message":format!("Board \"{board_key}\" still has cards; move or delete them first."),
                "cards":cards,
            }),
        ));
    }
    if current == expected {
        return Ok(None);
    }
    let intake_ready: bool = sqlx::query_scalar(INTAKE_READY)
        .bind(org_id)
        .bind(project_id)
        .bind(DEFAULT_INTAKE_ROUTE_KEYS)
        .fetch_one(&mut *tx)
        .await?;
    Ok(intake_ready.then(|| Refusal {
        status: StatusCode::CONFLICT,
        body: json!({
            "error":"revision_mismatch",
            "message":format!("Board \"{board_key}\" is at revision {current}, not {expected}; reload it and try again."),
        }),
    }))
}

/// The vendor's `z.string().min(1).max(128)`, which counts UTF-16 code units.
fn valid_board_key(key: &str) -> bool {
    (1..=128).contains(&key.encode_utf16().count())
}

/// `z.coerce.number().int().min(1)` over the query value, with zod's issue messages.
///
/// Each issue is `expectedRevision: <message>`, joined by `"; "` as the vendor's `issueMessage` does.
fn parse_expected_revision(raw: Option<&str>) -> Result<i64, String> {
    let number = js_number(raw);
    let issue = |message: &str| format!("expectedRevision: {message}");
    if number.is_nan() {
        return Err(issue("Invalid input: expected number, received NaN"));
    }
    if number.is_infinite() {
        let received = if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        };
        return Err(issue(&format!(
            "Invalid input: expected number, received {received}"
        )));
    }
    if number.fract() != 0.0 {
        return Err(issue("Invalid input: expected int, received number"));
    }
    if number > MAX_SAFE_INTEGER {
        return Err(issue("Too big: expected int to be <=9007199254740991"));
    }
    let mut issues = Vec::new();
    if number < -MAX_SAFE_INTEGER {
        issues.push(issue("Too small: expected int to be >=-9007199254740991"));
    }
    if number < 1.0 {
        issues.push(issue("Too small: expected number to be >=1"));
    }
    if issues.is_empty() {
        return Ok(number as i64);
    }
    Err(issues.join("; "))
}

/// JavaScript `Number(text)` for the query value. Absent is `NaN`, as `Number(undefined)` is.
fn js_number(raw: Option<&str>) -> f64 {
    let Some(raw) = raw else {
        return f64::NAN;
    };
    let text = raw.trim_matches(is_js_whitespace);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return radix_value(digits, radix);
        }
    }
    decimal_value(text)
}

/// `StrWhiteSpaceChar`: ECMAScript WhiteSpace and LineTerminator. U+0085 is not among them.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn radix_value(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value = 0.0_f64;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        value = value * f64::from(radix) + f64::from(digit);
    }
    value
}

/// The StrDecimalLiteral grammar, with an optional sign. Rejects what Rust's `f64` parser accepts
/// but JavaScript does not, such as `inf` and `nan`.
fn decimal_value(text: &str) -> f64 {
    let body = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if body == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

fn is_decimal_literal(body: &str) -> bool {
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(index) => (&body[..index], Some(&body[index + 1..])),
        None => (body, None),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok =
        (!int_part.is_empty() || !frac_part.is_empty()) && digits(int_part) && digits(frac_part);
    let exponent_ok = exponent.is_none_or(|exp| {
        let unsigned = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !unsigned.is_empty() && digits(unsigned)
    });
    mantissa_ok && exponent_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_issues_match_zod() {
        assert_eq!(
            parse_expected_revision(None).unwrap_err(),
            "expectedRevision: Invalid input: expected number, received NaN"
        );
        assert_eq!(
            parse_expected_revision(Some("0.5")).unwrap_err(),
            "expectedRevision: Invalid input: expected int, received number"
        );
        assert_eq!(
            parse_expected_revision(Some("0")).unwrap_err(),
            "expectedRevision: Too small: expected number to be >=1"
        );
        assert_eq!(
            parse_expected_revision(Some("-1e20")).unwrap_err(),
            "expectedRevision: Too small: expected int to be >=-9007199254740991; expectedRevision: Too small: expected number to be >=1"
        );
        assert_eq!(
            parse_expected_revision(Some("1e20")).unwrap_err(),
            "expectedRevision: Too big: expected int to be <=9007199254740991"
        );
        assert_eq!(
            parse_expected_revision(Some(" \u{3000}0x1f\u{feff}")),
            Ok(31)
        );
        assert_eq!(parse_expected_revision(Some("5.")), Ok(5));
        assert_eq!(parse_expected_revision(Some("+.5e1")), Ok(5));
        assert!(parse_expected_revision(Some("inf")).is_err());
        assert!(parse_expected_revision(Some("NaN")).is_err());
    }
}
