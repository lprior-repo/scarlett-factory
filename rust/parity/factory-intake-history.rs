//! PostgreSQL reads for Factory's intake exception lists (`storage/domains/boards/base.js`).

use chrono::{DateTime, SecondsFormat, SubsecRound, TimeDelta, Utc};
use indexmap::IndexMap;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder};

const SELECT: &str = "SELECT id::text AS id, outcome, evaluator, board_key, route_id, reason, \
                      source_key, title, url, decided_at FROM factory_intake_decisions WHERE org_id = ";

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Decision {
    id: String,
    outcome: String,
    evaluator: String,
    board_key: Option<String>,
    route_id: Option<String>,
    reason: Option<String>,
    source_key: Option<String>,
    title: String,
    url: Option<String>,
    #[serde(serialize_with = "serialize_timestamp")]
    decided_at: DateTime<Utc>,
}

fn serialize_timestamp<S: Serializer>(time: &DateTime<Utc>, ser: S) -> Result<S::Ok, S::Error> {
    ser.serialize_str(&time.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn scoped<'a>(org: &'a str, project: &'a str) -> QueryBuilder<'a, Postgres> {
    let mut query = QueryBuilder::new(SELECT);
    query
        .push_bind(org)
        .push(" AND factory_project_id = ")
        .push_bind(project);
    query
}

/// An issued cursor has millisecond precision even if a database row has finer precision.
/// Compare the stored tuple to that exact instant, without rounding the stored row.
pub(super) async fn not_routed(
    pool: &PgPool,
    org: &str,
    project: &str,
    limit: u32,
    cursor: Option<(i64, &str)>,
) -> Result<Value, sqlx::Error> {
    let mut query = scoped(org, project);
    query.push(" AND outcome = 'not_routed' AND resolved_at IS NULL");
    if let Some((epoch_ms, id)) = cursor {
        query
            .push(" AND (decided_at, id) > (TIMESTAMPTZ 'epoch' + ")
            .push_bind(epoch_ms)
            .push("::bigint * interval '1 millisecond', ")
            .push_bind(id)
            .push("::text::uuid)");
    }
    query
        .push(" ORDER BY decided_at ASC, id ASC LIMIT ")
        .push_bind(i64::from(limit) + 1);
    let mut decisions = query.build_query_as::<Decision>().fetch_all(pool).await?;
    let count = limit as usize;
    let next_cursor = if decisions.len() > count {
        decisions.truncate(count);
        decisions.last().map(|last| {
            format!(
                "{}_{}",
                last.decided_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                last.id
            )
        })
    } else {
        None
    };
    Ok(json!({ "notRouted": decisions, "nextCursor": next_cursor, "canEdit": true }))
}

const SKIPPED_PAGE: i64 = 500;
const SKIPPED_WINDOW: TimeDelta = TimeDelta::days(30);

#[derive(Serialize)]
struct Summary {
    count: u64,
    latest: Decision,
}

pub(super) async fn skipped(pool: &PgPool, org: &str, project: &str) -> Result<Value, sqlx::Error> {
    let since = (Utc::now() - SKIPPED_WINDOW).trunc_subsecs(3);
    let mut after = None;
    let mut groups: IndexMap<String, Summary> = IndexMap::new();
    loop {
        let mut query = scoped(org, project);
        query
            .push(" AND outcome = 'rule_skipped' AND decided_at >= ")
            .push_bind(since);
        if let Some((at, id)) = &after {
            query
                .push(" AND (decided_at, id) < (")
                .push_bind(*at)
                .push(", ")
                .push_bind(id)
                .push("::text::uuid)");
        }
        query
            .push(" ORDER BY decided_at DESC, id DESC LIMIT ")
            .push_bind(SKIPPED_PAGE);
        let page = query.build_query_as::<Decision>().fetch_all(pool).await?;
        after = page
            .last()
            .filter(|_| page.len() == SKIPPED_PAGE as usize)
            .map(|row| (row.decided_at.trunc_subsecs(3), row.id.clone()));
        for row in page {
            let Some(route) = row
                .route_id
                .as_deref()
                .filter(|route| !route.is_empty() && !inherited_key(route))
            else {
                continue;
            };
            if let Some(group) = groups.get_mut(route) {
                group.count += 1;
            } else {
                groups.insert(
                    route.to_owned(),
                    Summary {
                        count: 1,
                        latest: row,
                    },
                );
            }
        }
        if after.is_none() {
            break;
        }
    }
    // Object.entries enumerates array-index keys before the other keys in insertion order.
    if groups.keys().any(|key| array_index(key).is_some()) {
        groups.sort_by(|left, _, right, _| {
            array_index(left)
                .unwrap_or(u32::MAX)
                .cmp(&array_index(right).unwrap_or(u32::MAX))
        });
    }
    let skipped: Vec<_> = groups.into_iter().map(|(route, summary)| {
        json!({ "routeId": route, "count": summary.count, "latest": summary.latest })
    }).collect();
    Ok(json!({ "skipped": skipped }))
}

fn array_index(key: &str) -> Option<u32> {
    match key.as_bytes() {
        [b'0'] | [b'1'..=b'9', ..] if key.bytes().all(|b| b.is_ascii_digit()) => {
            key.parse().ok().filter(|&value| value != u32::MAX)
        }
        _ => None,
    }
}

// The original summary uses a plain object, so these inherited names never become own keys.
fn inherited_key(key: &str) -> bool {
    matches!(
        key,
        "__proto__"
            | "constructor"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toString"
            | "valueOf"
            | "toLocaleString"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}
