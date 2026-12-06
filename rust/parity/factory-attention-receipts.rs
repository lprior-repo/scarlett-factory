//! Read, archive and restore of Factory attention receipts for the local signed-in user.
//! Agent-waiting receipts depend on in-memory parked sessions and stay with the original.
//! Uppercase project ids keep the vendor's raw-text key and also stay with the original.

#![forbid(unsafe_code)]

use axum::Extension;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};


use super::factory_intake_rules::project_not_found_body;
use super::factory_metrics_storage::split_migration_pending_on;
use super::factory_projects::is_uuid;
use super::{ProjectReads, local_mutation_request, native_json};

/// `Number.MAX_SAFE_INTEGER`, the bound the vendor's occurrence transform enforces.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const AUTOMATION_FAILED: &str = "automation-failed";
const AUTOMATION_PROPOSED: &str = "automation-proposed";
const AGENT_WAITING: &str = "agent-waiting";

const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const RECEIPT_TABLE: &str = "SELECT to_regclass('factory_attention_receipts') IS NOT NULL";
// Every receipt write for an automation source takes this decision row lock first, so the
// currency check and the receipt write cannot interleave with a decision status change.
const SOURCE_LOCK: &str = "SELECT status, COALESCE(failure_occurrence, 0)::bigint \
    FROM factory_deferred_decisions \
    WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3 FOR UPDATE";
const RECEIPT_LOCK: &str = "SELECT id::text, state, archived_at \
    FROM factory_attention_receipts \
    WHERE org_id = $1 AND factory_project_id = $2 AND user_id = $3 AND kind = $4 \
        AND source_id = $5 AND occurrence = $6 FOR UPDATE";
// `read_at` is set once at insertion, so an update never writes it.
const INSERT_RECEIPT: &str = "INSERT INTO factory_attention_receipts (\
    id, org_id, factory_project_id, user_id, kind, source_id, occurrence, \
    state, read_at, archived_at, created_at, updated_at) \
    VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $8, $8) \
    RETURNING state, read_at, archived_at";
const UPDATE_RECEIPT: &str = "UPDATE factory_attention_receipts \
    SET state = $2, archived_at = $3, updated_at = $4 \
    WHERE id = $1::uuid \
    RETURNING state, read_at, archived_at";

#[derive(Deserialize)]
pub(super) struct ReceiptPath {
    id: String,
    kind: String,
    source_id: String,
    occurrence: String,
    action: String,
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<ReceiptPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        // `attentionRead`, `attentionArchive`, and `attentionRestore` are POST contracts
        // (routes/contracts.js:1711); unsupported methods must not be sent to a proxy.
        return native_json(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error":"Method not allowed"}),
            request.headers(),
        );
    }
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let Ok(Path(path)) = path else {
        return native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_attention_item"}),
            request.headers(),
        );
    };
    let action = match path.action.as_str() {
        "read" => Action::Read,
        "archive" => Action::Archive,
        "restore" => Action::Restore,
        _ => {
            return native_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"error":"invalid_attention_item"}),
                request.headers(),
            );
        }
    };
    let target = Target {
        org_id: "local",
        user_id: "local",
        project_id: &path.id,
        kind: &path.kind,
        source_id: &path.source_id,
        occurrence: &path.occurrence,
    };
    match receipt(&storage.pool, target, action).await {
        Ok(Some(reply)) => native_json(reply.status, reply.body, request.headers()),
        // attention.js:77-91: this native runtime has no parked sessions, so the live
        // provider's item is stale; an unavailable persistence schema is a server failure.
        Ok(None) if path.kind == AGENT_WAITING => {
            let reply = not_current();
            native_json(reply.status, reply.body, request.headers())
        }
        Ok(None) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"}),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native attention receipt error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}

/// The local tenant and the path of the attention item, as the caller decoded them.
#[derive(Clone, Copy)]
struct Target<'a> {
    org_id: &'a str,
    user_id: &'a str,
    project_id: &'a str,
    kind: &'a str,
    source_id: &'a str,
    occurrence: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read,
    Archive,
    Restore,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Read,
    Archived,
}

impl State {
    fn parse(stored: &str) -> Self {
        if stored == "archived" {
            Self::Archived
        } else {
            Self::Read
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Archived => "archived",
        }
    }
}

/// The state and archive stamp a write leaves on a receipt row.
#[derive(Debug, PartialEq, Eq)]
struct Change {
    state: State,
    archived_at: Option<DateTime<Utc>>,
}

/// The vendor's insert path, which stamps `read_at` and `updated_at` with `now`.
fn fresh(action: Action, now: DateTime<Utc>) -> Change {
    match action {
        Action::Archive => Change {
            state: State::Archived,
            archived_at: Some(now),
        },
        Action::Read | Action::Restore => Change {
            state: State::Read,
            archived_at: None,
        },
    }
}

/// The vendor's update path. A read keeps an existing archive, an archive always restamps,
/// and a restore clears the stamp. `read_at` is never part of the change.
fn revise(
    action: Action,
    current: State,
    current_archived_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Change {
    let archived =
        action == Action::Archive || (action == Action::Read && current == State::Archived);
    let archived_at = match action {
        Action::Archive => Some(now),
        _ if archived => current_archived_at.or(Some(now)),
        _ => None,
    };
    Change {
        state: if archived {
            State::Archived
        } else {
            State::Read
        },
        archived_at,
    }
}

/// The vendor's occurrence schema: `^(0|[1-9]\d*)$` and a safe integer after conversion.
fn parse_occurrence(raw: &str) -> Option<i64> {
    let canonical = raw == "0"
        || (raw
            .as_bytes()
            .first()
            .is_some_and(|byte| (b'1'..=b'9').contains(byte))
            && raw.bytes().all(|byte| byte.is_ascii_digit()));
    if !canonical {
        return None;
    }
    let value: i64 = raw.parse().ok()?;
    (value <= MAX_SAFE_INTEGER).then_some(value)
}

/// `Date`s hold milliseconds; PostgreSQL would otherwise keep microseconds.
pub(super) fn now_ms() -> Result<DateTime<Utc>, sqlx::Error> {
    DateTime::from_timestamp_millis(Utc::now().timestamp_millis())
        .ok_or_else(|| sqlx::Error::Protocol("clock outside the representable range".into()))
}

fn not_found() -> Reply {
    Reply {
        status: StatusCode::NOT_FOUND,
        body: project_not_found_body(),
    }
}

fn invalid_item() -> Reply {
    Reply {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        body: json!({"error":"invalid_attention_item"}),
    }
}

fn not_current() -> Reply {
    Reply {
        status: StatusCode::CONFLICT,
        body: json!({"error":"attention_item_not_current"}),
    }
}

type Stored = (String, DateTime<Utc>, Option<DateTime<Utc>>);

/// `Ok(None)` means the original must answer. The caller authenticates the local principal.
async fn receipt(
    pool: &PgPool,
    target: Target<'_>,
    action: Action,
) -> Result<Option<Reply>, sqlx::Error> {
    if !is_uuid(target.project_id) {
        return Ok(Some(not_found()));
    }
    if target
        .project_id
        .bytes()
        .any(|byte| byte.is_ascii_uppercase())
    {
        return Ok(None);
    }
    let mut tx = pool.begin().await?;
    if !project_exists(&mut tx, target.org_id, target.project_id).await? {
        return Ok(Some(not_found()));
    }
    let Some(occurrence) = parse_occurrence(target.occurrence) else {
        return Ok(Some(invalid_item()));
    };
    if !is_uuid(target.source_id)
        || !matches!(
            target.kind,
            AUTOMATION_FAILED | AUTOMATION_PROPOSED | AGENT_WAITING
        )
    {
        return Ok(Some(invalid_item()));
    }
    if target.kind == AGENT_WAITING
        || !storage_ready(&mut tx, target.org_id, target.project_id).await?
    {
        return Ok(None);
    }
    if !source_is_current(&mut tx, target, occurrence).await? {
        return Ok(Some(not_current()));
    }
    let stored = write_receipt(&mut tx, target, occurrence, action).await?;
    tx.commit().await?;
    Ok(Some(receipt_reply(target, occurrence, stored)))
}

pub(super) async fn project_exists(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(PROJECT_EXISTS)
        .bind(org)
        .bind(project)
        .fetch_one(conn)
        .await
}

pub(super) async fn storage_ready(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    let table_exists: bool = sqlx::query_scalar(RECEIPT_TABLE)
        .fetch_one(&mut *conn)
        .await?;
    Ok(table_exists && !split_migration_pending_on(conn, org, project).await?)
}

async fn source_is_current(
    conn: &mut PgConnection,
    target: Target<'_>,
    occurrence: i64,
) -> Result<bool, sqlx::Error> {
    let source: Option<(String, i64)> = sqlx::query_as(SOURCE_LOCK)
        .bind(target.source_id)
        .bind(target.org_id)
        .bind(target.project_id)
        .fetch_optional(conn)
        .await?;
    Ok(match (target.kind, source) {
        (AUTOMATION_FAILED, Some((status, failure))) => status == "failed" && failure == occurrence,
        (AUTOMATION_PROPOSED, Some((status, _))) => status == "proposed" && occurrence == 0,
        _ => false,
    })
}

async fn write_receipt(
    conn: &mut PgConnection,
    target: Target<'_>,
    occurrence_no: i64,
    action: Action,
) -> Result<Stored, sqlx::Error> {
    let Target {
        org_id,
        user_id,
        project_id,
        kind,
        source_id,
        ..
    } = target;
    let now = now_ms()?;
    let existing: Option<(String, String, Option<DateTime<Utc>>)> = sqlx::query_as(RECEIPT_LOCK)
        .bind(org_id)
        .bind(project_id)
        .bind(user_id)
        .bind(kind)
        .bind(source_id)
        .bind(occurrence_no)
        .fetch_optional(&mut *conn)
        .await?;
    match existing {
        None => {
            let change = fresh(action, now);
            sqlx::query_as(INSERT_RECEIPT)
                .bind(org_id)
                .bind(project_id)
                .bind(user_id)
                .bind(kind)
                .bind(source_id)
                .bind(occurrence_no)
                .bind(change.state.as_str())
                .bind(now)
                .bind(change.archived_at)
                .fetch_one(conn)
                .await
        }
        Some((id, stored, current_archived_at)) => {
            let change = revise(action, State::parse(&stored), current_archived_at, now);
            sqlx::query_as(UPDATE_RECEIPT)
                .bind(id)
                .bind(change.state.as_str())
                .bind(change.archived_at)
                .bind(now)
                .fetch_one(conn)
                .await
        }
    }
}

fn receipt_reply(target: Target<'_>, occurrence: i64, stored: Stored) -> Reply {
    let Target {
        project_id,
        kind,
        source_id,
        ..
    } = target;
    let (state, read_at, archived_at) = stored;
    Reply {
        status: StatusCode::OK,
        body: json!({"receipt": {
            "key": format!("factory:{project_id}:attention:{kind}:{source_id}:{occurrence}"),
            "state": state,
            "readAt": read_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "archivedAt": archived_at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        }}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u32) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + chrono::TimeDelta::milliseconds(i64::from(ms))
    }

    #[test]
    fn occurrence_accepts_only_canonical_safe_integers() {
        assert_eq!(parse_occurrence("0"), Some(0));
        assert_eq!(parse_occurrence("12"), Some(12));
        assert_eq!(
            parse_occurrence("9007199254740991"),
            Some(9_007_199_254_740_991)
        );
        for rejected in [
            "",
            "01",
            "+1",
            "-1",
            "1.0",
            "1e3",
            " 1",
            "9007199254740992",
            "99999999999999999999",
        ] {
            assert_eq!(parse_occurrence(rejected), None, "{rejected:?}");
        }
    }

    #[test]
    fn read_of_an_archived_receipt_keeps_the_archive_stamp() {
        let (archived, now) = (at(1_000), at(2_000));
        assert_eq!(
            revise(Action::Read, State::Archived, Some(archived), now),
            Change {
                state: State::Archived,
                archived_at: Some(archived),
            }
        );
    }

    #[test]
    fn repeated_archive_restamps_archived_at() {
        let (first, second) = (at(1_000), at(2_000));
        assert_eq!(
            revise(Action::Archive, State::Archived, Some(first), second),
            Change {
                state: State::Archived,
                archived_at: Some(second),
            }
        );
    }

    #[test]
    fn read_of_an_archived_receipt_without_a_stamp_stamps_now() {
        let now = at(2_000);
        assert_eq!(
            revise(Action::Read, State::Archived, None, now),
            Change {
                state: State::Archived,
                archived_at: Some(now),
            }
        );
    }

    #[test]
    fn restore_and_read_of_an_unarchived_receipt_clear_the_stamp() {
        let now = at(2_000);
        let restored = Change {
            state: State::Read,
            archived_at: None,
        };
        assert_eq!(
            revise(Action::Restore, State::Archived, Some(at(1_000)), now),
            restored
        );
        assert_eq!(revise(Action::Read, State::Read, None, now), restored);
    }

    #[test]
    fn new_receipts_follow_the_insert_rules() {
        let now = at(2_000);
        assert_eq!(
            fresh(Action::Archive, now),
            Change {
                state: State::Archived,
                archived_at: Some(now),
            }
        );
        assert_eq!(
            fresh(Action::Read, now),
            Change {
                state: State::Read,
                archived_at: None,
            }
        );
        assert_eq!(
            fresh(Action::Restore, now),
            Change {
                state: State::Read,
                archived_at: None,
            }
        );
    }
}
