//! Read/reconcile/persist the installed Factory intake-order behavior.
//!
//! Embed under `rust/parity/factory-*`; this is deliberately independent of the route/HTTP layer.
//! The caller runs `ensure()` first and filters the returned order against its HTTP registry.
//! JSONB columns are represented as `serde_json::Value` at the SQL boundary (the source schema is
//! declared as generic JSON); malformed stored order is an error rather than silently repaired.

use chrono::{DateTime, Utc};
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgRow};
use std::{collections::HashSet, sync::LazyLock};

const LEGACY_ARRIVAL: &str = "work_item.created";
const DEFAULT_ARRIVAL_EVENTS: [&str; 1] = [LEGACY_ARRIVAL];

pub(super) struct StoredOrder {
    pub(super) board_keys: Vec<String>,
    pub(super) origin: String,
    pub(super) project_evaluator: Option<String>,
}

pub(super) fn forced_evaluator() -> Option<&'static str> {
    match std::env::var("FACTORY_INTAKE_EVALUATOR").as_deref() {
        Ok("route-list") => Some("route-list"),
        Ok("intake-order") => Some("intake-order"),
        _ => None,
    }
}

pub(super) async fn uses_intake_order(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    if let Some(evaluator) = forced_evaluator() {
        return Ok(evaluator == "intake-order");
    }
    let evaluator: Option<Option<String>> = sqlx::query_scalar(
        "SELECT intake_evaluator FROM factory_intake_route_locks WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    Ok(evaluator.flatten().as_deref() == Some("intake-order"))
}

pub(super) struct LockRow {
    intake_order: Option<Value>,
    origin: Option<String>,
    project_evaluator: Option<String>,
}

struct Route {
    position: i32,
    board_key: String,
    enabled: bool,
    join_closed_issue: Option<bool>,
    opened_files_pull_requests: Option<bool>,
    on: Vec<String>,
    when: Option<Value>,
}

impl TryFrom<PgRow> for LockRow {
    type Error = sqlx::Error;

    fn try_from(row: PgRow) -> Result<Self, Self::Error> {
        Ok(Self {
            intake_order: row.try_get("intake_order")?,
            origin: row.try_get("intake_order_origin")?,
            project_evaluator: row.try_get("intake_evaluator")?,
        })
    }
}

fn stored_keys(value: Option<Value>) -> Result<Option<Vec<String>>, sqlx::Error> {
    value
        .map(|json| {
            serde_json::from_value(json).map_err(|error| sqlx::Error::Decode(Box::new(error)))
        })
        .transpose()
}

fn database_error(message: &'static str) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message,
    )))
}

fn collation() -> Result<&'static CollatorBorrowed<'static>, sqlx::Error> {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok());
    COLLATOR
        .as_ref()
        .ok_or_else(|| database_error("English locale collation data is unavailable"))
}

/// Sidebar order follows position, then the same en-US locale comparison as JS `localeCompare`.
async fn board_keys(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let collator = collation()?;
    let mut rows: Vec<(i32, String)> = sqlx::query(
        "SELECT position, board_key FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| Ok((row.try_get("position")?, row.try_get("board_key")?)))
    .collect::<Result<_, sqlx::Error>>()?;
    rows.sort_by(|(left_position, left_key), (right_position, right_key)| {
        left_position
            .cmp(right_position)
            .then_with(|| collator.compare(left_key, right_key))
    });
    Ok(rows.into_iter().map(|(_, key)| key).collect())
}

async fn route_rows(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<Vec<Route>, sqlx::Error> {
    let mut routes: Vec<Route> = sqlx::query(
        "SELECT position, board_key, enabled, join_closed_issue, opened_files_pull_requests, on_events, when_condition \
         FROM factory_intake_routes WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .fetch_all(&mut *connection)
    .await?
    .into_iter()
    .map(|row| {
        let raw_on: Option<Value> = row.try_get("on_events")?;
        let on = match raw_on {
            None | Some(Value::Null) => DEFAULT_ARRIVAL_EVENTS.iter().map(|event| (*event).to_owned()).collect(),
            Some(Value::Array(events)) => events.into_iter().map(|event| match event {
                Value::String(event) => Ok(event),
                _ => Err(database_error("stored intake route on_events contains a non-string")),
            }).collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(database_error("stored intake route on_events is not an array")),
        };
        let when: Option<Value> = row.try_get("when_condition")?;
        let when = when
            .filter(|condition| !condition.is_null())
            .map(normalize_legacy_rule_group)
            .transpose()?;
        Ok(Route {
            position: row.try_get("position")?,
            board_key: row.try_get("board_key")?,
            enabled: row.try_get("enabled")?,
            join_closed_issue: row.try_get("join_closed_issue")?,
            opened_files_pull_requests: row.try_get("opened_files_pull_requests")?,
            on,
            when,
        })
    })
    .collect::<Result<_, _>>()?;
    // `Vec::sort_by_key` is stable, as is the vendor's position-only JavaScript sort.
    routes.sort_by_key(|route| route.position);
    Ok(routes)
}

/// The same read-time field migration as `currentRuleGroup`; persisted JSON is never rewritten.
fn normalize_legacy_rule_group(mut group: Value) -> Result<Value, sqlx::Error> {
    let members = group
        .as_object_mut()
        .and_then(|object| object.get_mut("conditions"))
        .and_then(Value::as_array_mut)
        .ok_or_else(|| database_error("stored intake route when_condition is not a rule group"))?;
    members.iter_mut().try_for_each(|member| {
        if !member.is_object() {
            return Err(database_error(
                "stored intake route when_condition member is not an object",
            ));
        }
        if member.get("conditions").is_some() {
            let nested = std::mem::replace(member, Value::Null);
            *member = normalize_legacy_rule_group(nested)?;
        } else if member.get("field").and_then(Value::as_str) == Some("author.trusted")
            && let Some(object) = member.as_object_mut()
        {
            object.insert("field".to_owned(), Value::String("item.trusted".to_owned()));
        }
        Ok(())
    })?;
    Ok(group)
}

fn route_arrivals(route: &Route) -> (bool, bool) {
    arrival_kinds(&route.on, route.opened_files_pull_requests != Some(true))
}

pub(super) fn arrival_kinds(events: &[impl AsRef<str>], moves_only: bool) -> (bool, bool) {
    let mut issues = false;
    let mut pull_requests = false;
    for event in events {
        match event.as_ref() {
            LEGACY_ARRIVAL => return (true, true),
            "work_item.opened" => issues = true,
            "pull_request.opened" if !moves_only => pull_requests = true,
            _ => {}
        }
    }
    (issues, pull_requests)
}

fn catches_both_kinds(routes: &[Route], key: &str) -> bool {
    let (issues, pull_requests) = routes
        .iter()
        .filter(|route| {
            route.board_key == key && route.enabled && route.join_closed_issue != Some(true)
        })
        .fold((false, false), |(issues, pull_requests), route| {
            let kinds = kinds_taken_whole(route.when.as_ref(), route_arrivals(route));
            (issues || kinds.0, pull_requests || kinds.1)
        });
    issues && pull_requests
}

pub(super) fn kinds_taken_whole(
    when: Option<&Value>,
    (issues, pull_requests): (bool, bool),
) -> (bool, bool) {
    let Some(when) = when.filter(|value| !value.is_null()) else {
        return (issues, pull_requests);
    };
    if when.get("operator").and_then(Value::as_str) != Some("AND") {
        return (false, false);
    }
    let Some(conditions) = when.get("conditions").and_then(Value::as_array) else {
        return (false, false);
    };
    let [condition] = conditions.as_slice() else {
        return (false, false);
    };
    if condition.get("field").and_then(Value::as_str) != Some("source.kind")
        || condition.get("operator").and_then(Value::as_str) != Some("equals")
    {
        return (false, false);
    }
    let value = condition.get("value").and_then(Value::as_str);
    (
        issues && value == Some("issue"),
        pull_requests && value == Some("pull_request"),
    )
}

fn derive_order(routes: &[Route], sidebar: &[String]) -> Vec<String> {
    let known: HashSet<&str> = sidebar.iter().map(String::as_str).collect();
    let mut order = Vec::new();
    routes
        .iter()
        .filter(|route| {
            route.enabled
                && route.join_closed_issue != Some(true)
                && known.contains(route.board_key.as_str())
                && route_arrivals(route) != (false, false)
        })
        .for_each(|route| {
            if !order.iter().any(|key| key == &route.board_key) {
                order.push(route.board_key.clone());
            }
        });
    sidebar.iter().for_each(|key| {
        if !order.contains(key) {
            order.push(key.clone());
        }
    });
    order
}

fn reconcile_order(stored: &[String], sidebar: &[String], routes: &[Route]) -> Vec<String> {
    let known: HashSet<&str> = sidebar.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut order: Vec<String> = stored
        .iter()
        .filter(|key| known.contains(key.as_str()) && seen.insert(key.as_str()))
        .cloned()
        .collect();
    sidebar.iter().for_each(|key| {
        if !order.contains(key) {
            if let Some(index) = order
                .iter()
                .position(|other| catches_both_kinds(routes, other))
            {
                order.insert(index, key.clone());
            } else {
                order.push(key.clone());
            }
        }
    });
    order
}

async fn state(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
    registry_keys: &[String],
) -> Result<(LockRow, Vec<String>), sqlx::Error> {
    let row = sqlx::query(
        "SELECT intake_order, intake_order_origin, intake_evaluator FROM factory_intake_route_locks \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .fetch_one(&mut *connection)
    .await?;
    let lock = LockRow::try_from(row)?;
    let mut keys = board_keys(connection, org, project).await?;
    let extra = registry_keys
        .iter()
        .filter(|key| !keys.contains(key))
        .cloned()
        .collect::<Vec<_>>();
    keys.extend(extra);
    let routes = route_rows(connection, org, project).await?;
    let current = match stored_keys(lock.intake_order.clone())? {
        Some(stored) => stored,
        None => derive_order(&routes, &keys),
    };
    Ok((lock, reconcile_order(&current, &keys, &routes)))
}
fn same_keys(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(left, right)| left == right)
}

fn to_intake_order(lock: LockRow, keys: Vec<String>) -> StoredOrder {
    StoredOrder {
        board_keys: keys,
        origin: match lock.origin {
            Some(origin) => origin,
            None => "derived".to_owned(),
        },
        project_evaluator: lock.project_evaluator,
    }
}

/// Read a project's intake order. The warm path is read-only and takes no row lock. Cold reads
/// re-lock and refresh `locked_at` before re-reading, even if a racing writer already reconciled it.
pub(super) async fn read_order(
    pool: &PgPool,
    org: &str,
    project: &str,
    registry_keys: &[String],
) -> Result<StoredOrder, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    let (observed_lock, observed_keys) =
        state(&mut connection, org, project, registry_keys).await?;
    let observed_stored = stored_keys(observed_lock.intake_order.clone())?;
    if observed_stored
        .as_ref()
        .is_some_and(|stored| same_keys(stored, &observed_keys))
    {
        return Ok(to_intake_order(observed_lock, observed_keys));
    }
    drop(connection);

    let mut transaction = pool.begin().await?;
    let lock = lock_order(&mut transaction, org, project).await?;
    let mut keys = board_keys(&mut transaction, org, project).await?;
    let extra = registry_keys
        .iter()
        .filter(|key| !keys.contains(key))
        .cloned()
        .collect::<Vec<_>>();
    keys.extend(extra);
    let routes = route_rows(&mut transaction, org, project).await?;
    let current = match stored_keys(lock.intake_order.clone())? {
        Some(stored) => stored,
        None => derive_order(&routes, &keys),
    };
    let reconciled = reconcile_order(&current, &keys, &routes);
    if !stored_keys(lock.intake_order.clone())?
        .as_ref()
        .is_some_and(|stored| same_keys(stored, &reconciled))
    {
        sqlx::query(
            "UPDATE factory_intake_route_locks SET intake_order = $3 \
             WHERE org_id = $1 AND factory_project_id = $2",
        )
        .bind(org)
        .bind(project)
        .bind(sqlx::types::Json(&reconciled))
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(to_intake_order(lock, reconciled))
}

/// Acquires the same project lock as the original's intake rule mutations.
pub(super) async fn lock_order(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<LockRow, sqlx::Error> {
    let locked_at: DateTime<Utc> =
        DateTime::from_timestamp_millis(Utc::now().timestamp_millis())
            .ok_or_else(|| database_error("current time is outside the JavaScript Date range"))?;
    sqlx::query(
        "UPDATE factory_intake_route_locks SET locked_at = $3 \
         WHERE org_id = $1 AND factory_project_id = $2 \
         RETURNING intake_order, intake_order_origin, intake_evaluator",
    )
    .bind(org)
    .bind(project)
    .bind(locked_at)
    .fetch_one(connection)
    .await?
    .try_into()
}

/// Rule mutations invalidate the computed order, not a saved board permutation.
pub(super) async fn forget_derived_order(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_intake_route_locks SET intake_order = NULL \
         WHERE org_id = $1 AND factory_project_id = $2 AND intake_order_origin IS NULL",
    )
    .bind(org)
    .bind(project)
    .execute(connection)
    .await?;
    Ok(())
}

/// Permanently switch from derived order to the caller's complete board permutation.
pub(super) async fn set_order(
    pool: &PgPool,
    org: &str,
    project: &str,
    keys: &[&str],
    registry: &[String],
) -> Result<bool, sqlx::Error> {
    let mut remaining: HashSet<&str> = registry.iter().map(String::as_str).collect();
    if keys.len() != remaining.len() || !keys.iter().all(|key| remaining.remove(key)) {
        return Ok(false);
    }
    let mut transaction = pool.begin().await?;
    lock_order(&mut transaction, org, project).await?;
    sqlx::query(
        "UPDATE factory_intake_route_locks SET intake_order = $3, intake_order_origin = 'explicit' \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .bind(sqlx::types::Json(keys))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(true)
}

pub(super) async fn set_evaluator(
    pool: &PgPool,
    org: &str,
    project: &str,
    evaluator: &str,
) -> Result<Option<String>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let before = lock_order(&mut transaction, org, project)
        .await?
        .project_evaluator;
    sqlx::query(
        "UPDATE factory_intake_route_locks SET intake_evaluator = $3 \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .bind(evaluator)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(before)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(key: &str, events: &[&str], enabled: bool, when: Option<Value>) -> Route {
        Route {
            position: 0,
            board_key: key.to_owned(),
            enabled,
            join_closed_issue: Some(false),
            opened_files_pull_requests: Some(true),
            on: events.iter().map(|event| (*event).to_owned()).collect(),
            when,
        }
    }

    fn group(field: &str, value: &str) -> Value {
        serde_json::json!({"operator":"AND","conditions":[{"field":field,"operator":"equals","value":value}]})
    }

    #[test]
    fn derives_from_first_enabled_placing_route_then_sidebar() {
        let routes = vec![
            route("review", &["work_item.opened"], true, None),
            route("disabled", &["work_item.opened"], false, None),
        ];
        assert_eq!(
            derive_order(
                &routes,
                &["work".into(), "review".into(), "disabled".into()]
            ),
            vec!["review", "work", "disabled"]
        );
    }

    #[test]
    fn reconciliation_prunes_orphans_and_duplicates_and_is_idempotent() {
        let stored = vec!["ghost".into(), "work".into(), "work".into()];
        let routes = vec![];
        let once = reconcile_order(&stored, &["work".into(), "new".into()], &routes);
        let twice = reconcile_order(&once, &["work".into(), "new".into()], &routes);
        assert_eq!(once, vec!["work", "new"]);
        assert_eq!(twice, once);
    }

    #[test]
    fn new_boards_precede_a_catch_all() {
        let routes = vec![
            route("work", &["work_item.opened"], true, None),
            route("work", &["pull_request.opened"], true, None),
        ];
        let result = reconcile_order(&["work".into()], &["work".into(), "new".into()], &routes);
        assert_eq!(result, vec!["new", "work"]);
    }

    #[test]
    fn a_kind_filtered_single_route_is_not_a_catch_all() {
        let routes = vec![route(
            "work",
            &["work_item.opened", "pull_request.opened"],
            true,
            Some(group("source.kind", "issue")),
        )];
        assert!(!catches_both_kinds(&routes, "work"));
    }

    #[test]
    fn legacy_rule_field_is_normalized_recursively_without_touching_storage() {
        let old = serde_json::json!({"operator":"AND","conditions":[{"operator":"OR","conditions":[{"field":"author.trusted","operator":"equals","value":true}]}]});
        let normalized = normalize_legacy_rule_group(old.clone()).expect("valid stored rule group");
        assert_eq!(
            normalized["conditions"][0]["conditions"][0]["field"],
            "item.trusted"
        );
        assert_eq!(
            old["conditions"][0]["conditions"][0]["field"],
            "author.trusted"
        );
    }
}
