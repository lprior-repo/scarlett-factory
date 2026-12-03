//! Read-only project audit paging for requests admitted by Scarlett's local
//! authentication. The caller supplies the authenticated organization.

use axum::http::StatusCode;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 200;
/// Metadata key under which the writer stores the actor's display profile.
const ACTOR_PROFILE_KEY: &str = "__actorProfile";

/// The contract's `AUDIT_ACTIONS`, by namespace. Actions are `factory.<namespace>.<leaf>`.
const AUDIT_ACTIONS: &[(&str, &[&str])] = &[
    (
        "work_item",
        &[
            "created",
            "updated",
            "deleted",
            "stage_moved",
            "transition_rejected",
            "labels_reconciled",
        ],
    ),
    (
        "run",
        &[
            "started",
            "ended",
            "approved",
            "dismissed",
            "retry",
            "queued",
            "rejected",
        ],
    ),
    ("git", &["commit", "push", "pr_opened"]),
    ("agent", &["commit", "push", "pr_opened", "signaled"]),
    (
        "intake",
        &[
            "config_updated",
            "binding_updated",
            "label_route_updated",
            "routed_again",
        ],
    ),
    ("intake_order", &["updated", "evaluator_updated"]),
    ("session", &["owner_transferred"]),
    ("board", &["created", "updated", "deleted", "reset"]),
    ("skill", &["created", "updated", "reverted", "deleted"]),
    (
        "intake_route",
        &["created", "updated", "deleted", "reordered", "rerouted"],
    ),
    ("sandbox_env", &["set", "updated", "deleted"]),
];

/// Ids the factory writes for itself: never a person, so never a profile lookup.
const AUTOMATION_ACTORS: &[&str] = &[
    "factory",
    "system",
    "automation",
    "factory-rule-dispatcher",
    "factory-tool-result-rule",
];

pub(super) enum Read {
    /// The route's answer for the request: its status and JSON body.
    Reply {
        status: StatusCode,
        body: Value,
    },
    UseOriginal,
}

#[derive(sqlx::FromRow)]
struct AuditRow {
    id: String,
    actor_id: String,
    actor_type: String,
    action: String,
    targets: Option<Value>,
    metadata: Option<Value>,
    occurred_at: DateTime<Utc>,
}

/// The route's query keys after `c.req.query(key) || undefined`: an empty value is absent.
struct Params<'a> {
    namespaces: Option<&'a str>,
    actions: Option<&'a str>,
    actor: Option<&'a str>,
    before: Option<&'a str>,
    limit: Option<&'a str>,
}

const PROJECT_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE id = $2::uuid AND org_id = $1)";

// Newest-first keyset page. `before` is the strict `(occurred_at, id) < (cursor)` boundary of the
// `desc` ordering; the route never sends `after`, so the ascending form is not ported.
// The `$5::timestamptz IS NULL` guard keeps the no-cursor page on the same statement.
const EVENTS_SQL: &str = "SELECT id::text AS id, actor_id, actor_type, action, targets, metadata, \
    occurred_at \
    FROM audit_events \
    WHERE org_id = $1 AND factory_project_id = $2 \
    AND ($3::text[] IS NULL OR action = ANY($3::text[])) \
    AND ($4::text IS NULL OR actor_id = $4::text) \
    AND ($5::timestamptz IS NULL OR (occurred_at, id) < ($5::timestamptz, $6::uuid)) \
    ORDER BY occurred_at DESC, id DESC LIMIT $7";

pub(super) async fn get<'a>(
    pool: &PgPool,
    project_id: &str,
    org_id: &str,
    query: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<Read, sqlx::Error> {
    if !is_uuid(project_id) || !project_exists(pool, org_id, project_id).await? {
        return Ok(not_found());
    }
    let Some(params) = parse_params(query) else {
        return Ok(Read::UseOriginal);
    };
    let actions = match action_filter(&params) {
        Ok(actions) => actions,
        Err(code) => return Ok(reply(StatusCode::BAD_REQUEST, json!({"error": code}))),
    };
    let limit = page_limit(params.limit);
    let Some(before) = decode_before(params.before) else {
        return Ok(Read::UseOriginal);
    };
    let (cursor_at, cursor_id) = match before {
        Some((at, id)) => (Some(at), Some(id)),
        None => (None, None),
    };
    let mut rows: Vec<AuditRow> = sqlx::query_as::<_, AuditRow>(EVENTS_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(actions)
        .bind(params.actor)
        .bind(cursor_at)
        .bind(cursor_id)
        .bind((limit + 1) as i64)
        .fetch_all(pool)
        .await?;
    let has_more = rows.len() as u64 > limit;
    rows.truncate(limit as usize);

    let mut actors = Map::new();
    // LocalFactoryAuth has no user lookup. Display profiles come from the page's events.
    for row in &rows {
        if row.actor_type != "human"
            || !is_human_actor_id(&row.actor_id)
            || actors.contains_key(&row.actor_id)
        {
            continue;
        }
        let Some((name, avatar_url)) = row.metadata.as_ref().and_then(stored_profile) else {
            continue;
        };
        actors.insert(
            row.actor_id.clone(),
            profile_json(&row.actor_id, &name, avatar_url),
        );
    }

    let next_cursor = if has_more {
        rows.last().map(|last| {
            format!(
                "{}_{}",
                last.occurred_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
                last.id
            )
        })
    } else {
        None
    };
    let events: Vec<Value> = rows.into_iter().map(wire_event).collect();
    let mut body = json!({ "events": events, "actors": actors });
    if let Some(cursor) = next_cursor {
        body["nextCursor"] = json!(cursor);
    }
    Ok(reply(StatusCode::OK, body))
}

fn reply(status: StatusCode, body: Value) -> Read {
    Read::Reply { status, body }
}

fn not_found() -> Read {
    reply(StatusCode::NOT_FOUND, json!({"error": "Project not found"}))
}

/// The route parses a leading decimal integer, then clamps finite values to the page range.
fn page_limit(raw: Option<&str>) -> u64 {
    let Some(raw) = raw.map(js_trim) else {
        return DEFAULT_LIMIT;
    };
    let (negative, digits) = match raw.as_bytes().first() {
        Some(b'-') => (true, &raw[1..]),
        Some(b'+') => (false, &raw[1..]),
        _ => (false, raw),
    };
    let end = digits
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end]
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map_or(DEFAULT_LIMIT, |value| {
            if negative {
                1
            } else {
                value.clamp(1.0, MAX_LIMIT as f64) as u64
            }
        })
}

/// Query keys the route reads. Repeated keys are left to the original; unknown keys are ignored.
fn parse_params<'a>(query: impl Iterator<Item = (&'a str, &'a str)>) -> Option<Params<'a>> {
    let mut slots = [None; 5];
    let mut seen = [false; 5];
    for (key, value) in query {
        let slot = match key {
            "namespaces" => 0,
            "actions" => 1,
            "actor" => 2,
            "before" => 3,
            "limit" => 4,
            _ => continue,
        };
        if std::mem::replace(&mut seen[slot], true) {
            return None;
        }
        slots[slot] = Some(value).filter(|value| !value.is_empty());
    }
    Some(Params {
        namespaces: slots[0],
        actions: slots[1],
        actor: slots[2],
        before: slots[3],
        limit: slots[4],
    })
}

/// The route's `namespaces` and `actions` resolution, with its two 400 codes.
fn action_filter(params: &Params<'_>) -> Result<Option<Vec<String>>, &'static str> {
    let in_namespaces = params.namespaces.map(namespace_actions);
    if in_namespaces.as_ref().is_some_and(Vec::is_empty) {
        return Err("unknown_namespaces");
    }
    let named = params.actions.map(requested_actions);
    let actions = match (named, in_namespaces) {
        (Some(named), Some(in_namespaces)) => Some(
            named
                .into_iter()
                .filter(|action| in_namespaces.contains(action))
                .collect(),
        ),
        (Some(named), None) => Some(named),
        (None, in_namespaces) => in_namespaces,
    };
    if actions.as_ref().is_some_and(Vec::is_empty) {
        return Err("unknown_actions");
    }
    Ok(actions)
}

/// The JavaScript `String.prototype.trim` whitespace and line-terminator set, exactly.
fn js_trim(raw: &str) -> &str {
    raw.trim_matches(|c: char| {
        matches!(
            c,
            '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200A}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
    })
}

/// `raw.split(",").map(trim)`.
fn csv(raw: &str) -> impl Iterator<Item = &str> {
    raw.split(',').map(js_trim)
}

fn namespace_actions(raw: &str) -> Vec<String> {
    csv(raw)
        .filter_map(|name| {
            AUDIT_ACTIONS
                .iter()
                .find(|(namespace, _)| *namespace == name)
        })
        .flat_map(|(namespace, leaves)| {
            leaves
                .iter()
                .map(move |leaf| format!("factory.{namespace}.{leaf}"))
        })
        .collect()
}

fn requested_actions(raw: &str) -> Vec<String> {
    csv(raw)
        .filter(|action| is_audit_action(action))
        .map(str::to_owned)
        .collect()
}

fn is_audit_action(value: &str) -> bool {
    let mut parts = value.split('.');
    let (Some("factory"), Some(namespace), Some(leaf), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    AUDIT_ACTIONS
        .iter()
        .any(|(name, leaves)| *name == namespace && leaves.contains(&leaf))
}

fn is_human_actor_id(actor_id: &str) -> bool {
    !actor_id.is_empty()
        && !AUTOMATION_ACTORS.contains(&actor_id)
        && !actor_id.starts_with("agent:")
        && !actor_id.starts_with("github:")
        && !actor_id.starts_with("factory-project:")
}

/// The stored `__actorProfile` name and avatar. A profile needs a non-empty trimmed name.
fn stored_profile(metadata: &Value) -> Option<(String, Option<String>)> {
    let profile = metadata.get(ACTOR_PROFILE_KEY)?.as_object()?;
    Some((
        text_field(profile, "name")?,
        text_field(profile, "avatarUrl"),
    ))
}

fn text_field(profile: &Map<String, Value>, key: &str) -> Option<String> {
    profile
        .get(key)?
        .as_str()
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn profile_json(actor_id: &str, name: &str, avatar_url: Option<String>) -> Value {
    let mut profile = json!({"id": actor_id, "name": name});
    if let Some(avatar_url) = avatar_url {
        profile["avatarUrl"] = json!(avatar_url);
    }
    profile
}

/// `toWireAuditEvent`: the stored fields as stored, with the instant at millisecond precision.
fn wire_event(row: AuditRow) -> Value {
    json!({
        "id": row.id,
        "actorId": row.actor_id,
        "actorType": row.actor_type,
        "action": row.action,
        "targets": row.targets.unwrap_or(Value::Null),
        "metadata": row.metadata.unwrap_or(Value::Null),
        "occurredAt": row.occurred_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// The `before` cursor. Outer `None` means use the original; inner `None` means the cursor is
/// ignored, as `decodeAuditCursor` returns no cursor for it and the first page is served.
fn decode_before(raw: Option<&str>) -> Option<Option<(DateTime<Utc>, &str)>> {
    let Some(raw) = raw else {
        return Some(None);
    };
    let Some(separator) = raw.rfind('_').filter(|&index| index > 0) else {
        return Some(None);
    };
    let (instant, id) = (&raw[..separator], &raw[separator + 1..]);
    if id.is_empty() {
        return Some(None);
    }
    let at = canonical_instant(instant)?;
    if !is_uuid(id) {
        return None;
    }
    Some(Some((at, id)))
}

/// Only the `toISOString()` shape: `YYYY-MM-DDTHH:MM:SS.sssZ`.
fn canonical_instant(raw: &str) -> Option<DateTime<Utc>> {
    let shape_ok = raw.len() == 24
        && raw.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            10 => byte == b'T',
            13 | 16 => byte == b':',
            19 => byte == b'.',
            23 => byte == b'Z',
            _ => byte.is_ascii_digit(),
        });
    if !shape_ok {
        return None;
    }
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

async fn project_exists(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(PROJECT_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(pool)
        .await
}
