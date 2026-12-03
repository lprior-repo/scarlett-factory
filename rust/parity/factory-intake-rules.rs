//! Native `GET /web/factory/projects/:id/intake-routes`, for a project whose only board is the
//! seeded Work board. Anything the vendor would write, or any board this slice cannot prove, is
//! delegated to Node.

use std::collections::BTreeSet;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work};
use super::factory_projects::is_uuid;

const ORIGINAL_DEFAULT_KEYS: &[&str] = &["outside-authors"];
pub(super) const DEFAULT_INTAKE_ROUTE_KEYS: &[&str] = &[
    "outside-authors",
    "outside-author-pull-requests",
    "pull-requests",
    "closed-completed",
    "closed-canceled",
    "reopened",
    "pull-request-merged",
    "pull-request-closed",
    "pull-request-closed-issue",
    "pull-request-updated",
    "pull-request-review-requested",
    "linked-pull-request",
    "everything-else",
];
const DEFAULT_ROUTE_EVENTS: &[&str] = &["work_item.created"];
const WORK_BOARD_KEY: &str = "work";
const PROJECT_NOT_FOUND_BODY: &str = "Project not found";

/// The Work board's phases, as the guard proves them: `(phase_key, kind)`, in board order.
const WORK_PHASES: &[(&str, &str)] = &[
    ("intake", "resting"),
    ("planning", "working"),
    ("execute", "working"),
    ("pr-review", "working"),
    ("done", "terminal"),
    ("canceled", "terminal"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegateReason {
    /// The vendor's `#ensureIntakeRoutes` inserts the lock row.
    LockMissing,
    /// The vendor's `#ensureIntakeRoutes` seeds default routes missing from `seeded_defaults`.
    DefaultsMissing,
    /// The Work board is not in the seeded shape this slice renders.
    WorkNotSeeded,
    /// A route refers to a board or legacy phase outside the proven Work definition.
    UnsupportedTarget,
    /// Two routes share a position, so the vendor's order (`findMany` with no tie breaker) is unknown.
    AmbiguousPosition,
}

#[derive(Debug, PartialEq)]
pub enum IntakeRouteList {
    /// 200 `intakeRoutes`: each entry is the vendor's `present()` output, without `canEdit`.
    Listed(Vec<Value>),
    /// 404 `{"error":"Project not found"}`: the id is not a UUID or not a project of the org.
    ProjectNotFound,
    /// 422 `{"error":"invalid_request","message":"boardKey: …"}`.
    InvalidBoardKey(String),
    Delegate(DelegateReason),
}

#[derive(Debug, thiserror::Error)]
pub enum IntakeRouteError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("{what} is malformed: {reason}")]
    Malformed { what: String, reason: String },
}

/// Vendor `intakeRouteList.querySchema`: `boardKey` is optional and 1 to 128 characters.
/// Installed Zod counts Unicode code points for string length limits.
#[derive(Debug, PartialEq, Eq)]
enum BoardKeyQueryError {
    TooSmall,
    TooBig,
}

/// Validates the raw `boardKey` query value. `None` means the parameter was absent.
fn parse_board_key_query(raw: Option<&str>) -> Result<Option<&str>, BoardKeyQueryError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw.chars().take(129).count() {
        0 => Err(BoardKeyQueryError::TooSmall),
        1..=128 => Ok(Some(raw)),
        _ => Err(BoardKeyQueryError::TooBig),
    }
}

/// The 422 message for a refused `boardKey`: the vendor's `issueMessage` joins `path: message`.
fn board_key_message(error: &BoardKeyQueryError) -> &'static str {
    match error {
        BoardKeyQueryError::TooSmall => {
            "boardKey: Too small: expected string to have >=1 characters"
        }
        BoardKeyQueryError::TooBig => "boardKey: Too big: expected string to have <=128 characters",
    }
}

/// Body of the 404 the vendor refuses an unknown project with.
pub fn project_not_found_body() -> Value {
    json!({ "error": PROJECT_NOT_FOUND_BODY })
}

/// Body of the 422 the vendor refuses an invalid `boardKey` with.
pub fn invalid_board_key_body(message: &str) -> Value {
    json!({ "error": "invalid_request", "message": message })
}

struct IntakeRoute {
    id: String,
    name: String,
    enabled: bool,
    position: i32,
    when_condition: Option<Value>,
    board_key: String,
    phase_key: Option<String>,
    on_events: Option<Value>,
    join_closed_issue: Option<bool>,
    opened_files_pull_requests: Option<bool>,
    outsider_pull_requests_gated: Option<bool>,
    move_to_board_key: Option<String>,
    revision: i32,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

impl IntakeRoute {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            enabled: row.try_get("enabled")?,
            position: row.try_get("position")?,
            when_condition: row.try_get("when_condition")?,
            board_key: row.try_get("board_key")?,
            phase_key: row.try_get("phase_key")?,
            on_events: row.try_get("on_events")?,
            join_closed_issue: row.try_get("join_closed_issue")?,
            opened_files_pull_requests: row.try_get("opened_files_pull_requests")?,
            outsider_pull_requests_gated: row.try_get("outsider_pull_requests_gated")?,
            move_to_board_key: row.try_get("move_to_board_key")?,
            revision: row.try_get("revision")?,
            created_by: row.try_get("created_by")?,
            created_at: row.try_get("created_at")?,
            updated_by: row.try_get("updated_by")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    /// Vendor `routeEvents`.
    fn events(&self) -> Result<Vec<String>, IntakeRouteError> {
        match &self.on_events {
            None | Some(Value::Null) => Ok(DEFAULT_ROUTE_EVENTS
                .iter()
                .map(|e| (*e).to_owned())
                .collect()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| IntakeRouteError::Malformed {
                            what: format!("intake route `{}` on_events", self.id),
                            reason: "an event is not a string".to_owned(),
                        })
                })
                .collect(),
            Some(_) => Err(IntakeRouteError::Malformed {
                what: format!("intake route `{}` on_events", self.id),
                reason: "not an array".to_owned(),
            }),
        }
    }

    /// Vendor `routeArrivals().pullRequestOpenedMovesOnly`.
    fn pull_request_opened_moves_only(&self, on: &[String]) -> bool {
        self.opened_files_pull_requests != Some(true)
            && on.iter().any(|e| e == "pull_request.opened")
    }

    /// Vendor `arrivalKinds(route).size > 0` (`placesNewCards`).
    fn places_new_cards(&self, on: &[String]) -> bool {
        let moves_only = self.pull_request_opened_moves_only(on);
        on.iter()
            .any(|e| e == "work_item.opened" || e == "work_item.created")
            || (on.iter().any(|e| e == "pull_request.opened") && !moves_only)
    }
}

/// Vendor `currentRuleGroup`: a stored condition naming `author.trusted` reads as `item.trusted`.
fn current_rule_group(group: &Value) -> Result<Value, String> {
    let Value::Object(map) = group else {
        return Err("a rule group is not an object".to_owned());
    };
    let Some(Value::Array(members)) = map.get("conditions") else {
        return Err("a rule group has no conditions list".to_owned());
    };
    let mut out = map.clone();
    let members = members
        .iter()
        .map(current_rule_member)
        .collect::<Result<Vec<_>, _>>()?;
    out.insert("conditions".to_owned(), Value::Array(members));
    Ok(Value::Object(out))
}

fn current_rule_member(member: &Value) -> Result<Value, String> {
    let Value::Object(map) = member else {
        return Err("a rule member is not an object".to_owned());
    };
    if map.contains_key("conditions") {
        return current_rule_group(member);
    }
    let mut out = map.clone();
    if map.get("field").and_then(Value::as_str) == Some("author.trusted") {
        out.insert("field".to_owned(), Value::String("item.trusted".to_owned()));
    }
    Ok(Value::Object(out))
}

/// The Work board's phase kind, from the guarded phase table.
fn work_phase_kind(key: &str) -> Option<&'static str> {
    WORK_PHASES
        .iter()
        .find(|(phase, _)| *phase == key)
        .map(|(_, kind)| *kind)
}

/// Vendor `intakeTargetProblem`, with Work as the only installed board. The message `present()` reports,
/// or `None` when the route is sound.
fn target_problem(route: &IntakeRoute, on: &[String]) -> Option<String> {
    let move_key = route
        .move_to_board_key
        .as_deref()
        .filter(|key| !key.is_empty());
    let phase_key = route.phase_key.as_deref().filter(|key| !key.is_empty());
    let places = route.places_new_cards(on);
    let joins = route.join_closed_issue == Some(true);
    if move_key.is_some() && (joins || places) {
        return Some(
            "Only a route moving existing cards on later events can send them to another board: its `on` must not name an arrival event (`work_item.opened`, `pull_request.opened` or `work_item.created`).".to_owned(),
        );
    }
    if joins
        && on
            .iter()
            .any(|e| e != "pull_request.opened" && e != "work_item.created")
    {
        return Some(
            "A route that joins a pull request to the card of the issue it closes handles only pull requests arriving: its `on` must be `pull_request.opened` alone.".to_owned(),
        );
    }
    let phase = phase_key?;
    let kind = work_phase_kind(phase);
    let board = WORK_BOARD_KEY;
    let unknown_phase = || Some(format!("Board \"{board}\" has no phase \"{phase}\"."));
    if joins {
        return match kind {
            Some("terminal") => Some(format!(
                "Phase \"{phase}\" on board \"{board}\" is terminal; a card a pull request joins can't move there."
            )),
            Some(_) => None,
            None => unknown_phase(),
        };
    }
    let Some(kind) = kind else {
        return unknown_phase();
    };
    if places && kind == "terminal" {
        return Some(format!(
            "Phase \"{phase}\" on board \"{board}\" is terminal; new cards can't land there."
        ));
    }
    None
}

/// Vendor `#ensureIntakeRoutes`' writes: the lock row and any seeded default still missing.
async fn seed_gap(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<Option<DelegateReason>, IntakeRouteError> {
    let Some(lock) = sqlx::query(
        "SELECT seeded_defaults FROM factory_intake_route_locks WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(Some(DelegateReason::LockMissing));
    };
    let seeded: Vec<String> = match lock.try_get::<Option<Value>, _>("seeded_defaults")? {
        None | Some(Value::Null) => ORIGINAL_DEFAULT_KEYS
            .iter()
            .map(|k| (*k).to_owned())
            .collect(),
        Some(Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                Value::String(key) => Ok(key),
                _ => Err(IntakeRouteError::Malformed {
                    what: "intake route lock seeded_defaults".to_owned(),
                    reason: "an entry is not a string".to_owned(),
                }),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => {
            return Err(IntakeRouteError::Malformed {
                what: "intake route lock seeded_defaults".to_owned(),
                reason: "not an array".to_owned(),
            });
        }
    };
    let seeded: BTreeSet<&str> = seeded.iter().map(String::as_str).collect();
    if DEFAULT_INTAKE_ROUTE_KEYS
        .iter()
        .any(|key| !seeded.contains(key))
    {
        return Ok(Some(DelegateReason::DefaultsMissing));
    }
    Ok(None)
}

/// Lists a project's intake routes in position order, optionally only those targeting `board_key`.
/// `board_key` is the raw query value; validation follows the project check, as the vendor orders it.
/// The caller adds `canEdit`.
pub async fn list_intake_routes(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: Option<&str>,
) -> Result<IntakeRouteList, IntakeRouteError> {
    if !is_uuid(project_id) || !project_exists(pool, org_id, project_id).await? {
        return Ok(IntakeRouteList::ProjectNotFound);
    }
    let board_key = match parse_board_key_query(board_key) {
        Ok(key) => key,
        Err(error) => {
            return Ok(IntakeRouteList::InvalidBoardKey(
                board_key_message(&error).to_owned(),
            ));
        }
    };
    match require_seeded_work(pool, org_id, project_id).await {
        Ok(()) => {}
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(_) => return Ok(IntakeRouteList::Delegate(DelegateReason::WorkNotSeeded)),
    }
    if let Some(reason) = seed_gap(pool, org_id, project_id).await? {
        return Ok(IntakeRouteList::Delegate(reason));
    }

    let rows = sqlx::query(
        "SELECT id::text AS id, name, enabled, position, when_condition, board_key, phase_key, on_events, \
                join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated, move_to_board_key, \
                revision, created_by, created_at, updated_by, updated_at \
         FROM factory_intake_routes \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut all = rows
        .iter()
        .map(IntakeRoute::from_row)
        .collect::<Result<Vec<_>, _>>()?;
    // The vendor sorts by `position` alone, so equal positions leave the order to the database.
    all.sort_by_key(|route| route.position);
    if all
        .windows(2)
        .any(|pair| pair[0].position == pair[1].position)
    {
        return Ok(IntakeRouteList::Delegate(DelegateReason::AmbiguousPosition));
    }

    let mut routes = Vec::with_capacity(all.len());
    for route in all
        .iter()
        .filter(|route| board_key.is_none_or(|key| route.board_key == key))
    {
        if route.board_key != WORK_BOARD_KEY
            || route
                .move_to_board_key
                .as_deref()
                .is_some_and(|key| !key.is_empty() && key != WORK_BOARD_KEY)
            || route.phase_key.as_deref() == Some("triage")
        {
            return Ok(IntakeRouteList::Delegate(DelegateReason::UnsupportedTarget));
        }
        let on = route.events()?;
        let problem = target_problem(route, &on);
        routes.push(present(route, &on, problem)?);
    }
    Ok(IntakeRouteList::Listed(routes))
}

async fn project_exists(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid")
            .bind(org_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .is_some(),
    )
}

/// Vendor `toIntakeRouteRecord` followed by `present()`: org and project ids dropped, `problems` added.
fn present(
    route: &IntakeRoute,
    on: &[String],
    problem: Option<String>,
) -> Result<Value, IntakeRouteError> {
    let when = match &route.when_condition {
        None | Some(Value::Null) => Value::Null,
        Some(group) => current_rule_group(group).map_err(|reason| IntakeRouteError::Malformed {
            what: format!("intake route `{}` when_condition", route.id),
            reason,
        })?,
    };
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(route.id));
    out.insert("name".to_owned(), json!(route.name));
    out.insert("enabled".to_owned(), json!(route.enabled));
    out.insert("position".to_owned(), json!(route.position));
    out.insert("when".to_owned(), when);
    out.insert(
        "target".to_owned(),
        json!({
            "boardKey": route.board_key,
            "phaseKey": route.phase_key,
            "joinClosedIssue": route.join_closed_issue == Some(true),
            "moveToBoardKey": route.move_to_board_key,
        }),
    );
    out.insert("on".to_owned(), json!(on));
    if route.pull_request_opened_moves_only(on) {
        out.insert("pullRequestOpenedMovesOnly".to_owned(), json!(true));
    }
    if route.outsider_pull_requests_gated != Some(false) {
        out.insert("outsiderPullRequestsGated".to_owned(), json!(true));
    }
    out.insert("revision".to_owned(), json!(route.revision));
    out.insert("createdBy".to_owned(), json!(route.created_by));
    out.insert(
        "createdAt".to_owned(),
        json!(
            route
                .created_at
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        ),
    );
    out.insert("updatedBy".to_owned(), json!(route.updated_by));
    out.insert(
        "updatedAt".to_owned(),
        json!(
            route
                .updated_at
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        ),
    );
    out.insert(
        "problems".to_owned(),
        json!(problem.into_iter().collect::<Vec<_>>()),
    );
    Ok(Value::Object(out))
}
