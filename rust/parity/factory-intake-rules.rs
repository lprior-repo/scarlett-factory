//! Native `GET /web/factory/projects/:id/intake-routes` for local Factory projects.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use sqlx::postgres::PgRow;
use sqlx::{Executor, Postgres};
use sqlx::{PgPool, Row};

use super::factory_boards::current_rule_group;
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_order_compare::{ArrivalBoard, PhaseKind};
use super::factory_intake_order_store::{arrival_kinds, kinds_taken_whole};
use super::factory_intake_registry::{RegisteredBoard, RegistryError, registry};
use super::factory_metrics_storage::split_migration_pending;
use super::factory_sandbox_env_read::project_exists;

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
pub(super) const DEFAULT_ROUTE_EVENTS: &[&str] = &["work_item.created"];
const PROJECT_NOT_FOUND_BODY: &str = "Project not found";

#[derive(Debug, PartialEq)]
pub(super) enum IntakeRouteList {
    /// 200 `intakeRoutes`: each entry is the vendor's `present()` output, without `canEdit`.
    Listed(Vec<Value>),
    /// 404 `{"error":"Project not found"}`: the id is not a UUID or not a project of the org.
    ProjectNotFound,
    /// 422 `{"error":"invalid_request","message":"boardKey: …"}`.
    InvalidBoardKey(String),
    Delegate,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum IntakeRouteError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Registry(#[from] RegistryError),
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

pub(super) struct IntakeRoute {
    id: String,
    name: String,
    enabled: bool,
    position: i32,
    when_condition: Value,
    board_key: String,
    phase_key: Option<String>,
    on_events: Vec<String>,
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

#[derive(Clone, Copy)]
pub(super) struct RuleTarget<'a> {
    pub(super) board: &'a str,
    pub(super) phase: Option<&'a str>,
    pub(super) join: bool,
    pub(super) move_to: Option<&'a str>,
}

impl IntakeRoute {
    pub(super) fn audit_target(&self) -> Value {
        json!({"type":"intake_route","id":self.id,"name":self.name})
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn revision(&self) -> i32 {
        self.revision
    }

    pub(super) fn position(&self) -> i32 {
        self.position
    }

    pub(super) fn catch_all_kinds(&self) -> (bool, bool) {
        if !self.enabled || self.join_closed_issue == Some(true) {
            return (false, false);
        }
        kinds_taken_whole(
            Some(self.when()),
            arrival_kinds(self.events(), self.pull_request_opened_moves_only()),
        )
    }

    pub(super) fn when(&self) -> &Value {
        &self.when_condition
    }

    pub(super) fn events(&self) -> &[String] {
        &self.on_events
    }

    pub(super) fn target(&self) -> RuleTarget<'_> {
        RuleTarget {
            board: &self.board_key,
            phase: self.phase_key.as_deref(),
            join: self.join_closed_issue == Some(true),
            move_to: self.move_to_board_key.as_deref(),
        }
    }

    fn from_row(row: &PgRow) -> Result<Self, IntakeRouteError> {
        let id: String = row.try_get("id")?;
        let when_condition = current_rule_group(
            row.try_get::<Option<Value>, _>("when_condition")?
                .unwrap_or(Value::Null),
        )
        .map_err(|reason| IntakeRouteError::Malformed {
            what: format!("intake route `{id}` when_condition"),
            reason,
        })?;
        let on_events = route_events(&id, row.try_get("on_events")?)?;
        Ok(Self {
            id,
            name: row.try_get("name")?,
            enabled: row.try_get("enabled")?,
            position: row.try_get("position")?,
            when_condition,
            board_key: row.try_get("board_key")?,
            phase_key: row.try_get("phase_key")?,
            on_events,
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
    /// Vendor `routeArrivals().pullRequestOpenedMovesOnly`.
    pub(super) fn pull_request_opened_moves_only(&self) -> bool {
        self.opened_files_pull_requests != Some(true)
            && self.on_events.iter().any(|e| e == "pull_request.opened")
    }
}

/// Stored routes from before event selection file both issues and pull requests.
fn route_events(id: &str, stored: Option<Value>) -> Result<Vec<String>, IntakeRouteError> {
    let malformed = |reason: &str| IntakeRouteError::Malformed {
        what: format!("intake route `{id}` on_events"),
        reason: reason.to_owned(),
    };
    match stored {
        None | Some(Value::Null) => Ok(DEFAULT_ROUTE_EVENTS
            .iter()
            .map(|event| (*event).to_owned())
            .collect()),
        Some(Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                Value::String(event) => Ok(event),
                _ => Err(malformed("an event is not a string")),
            })
            .collect(),
        Some(_) => Err(malformed("not an array")),
    }
}

/// Why a route cannot place or move a card to its destination in this project's registry.
pub(super) fn target_problem<'a>(
    find_board: impl Fn(&str) -> Option<&'a ArrivalBoard>,
    target: RuleTarget<'_>,
    events: &[impl AsRef<str>],
    moves_only: bool,
) -> Option<(&'static str, String)> {
    let missing_board = |key| {
        Some((
            "unknown_board",
            format!("Board \"{key}\" is not installed in this project."),
        ))
    };
    let Some(owner) = find_board(target.board) else {
        return missing_board(target.board);
    };
    let move_key = target.move_to.filter(|key| !key.is_empty());
    let phase_key = target.phase.filter(|key| !key.is_empty());
    let places = arrival_kinds(events, moves_only) != (false, false);
    if move_key.is_some() && (target.join || places) {
        return Some(("move_on_arrival",
            "Only a route moving existing cards on later events can send them to another board: its `on` must not name an arrival event (`work_item.opened`, `pull_request.opened` or `work_item.created`).".to_owned(),
        ));
    }
    let board = if let Some(key) = move_key {
        let Some(destination) = find_board(key) else {
            return missing_board(key);
        };
        destination
    } else {
        owner
    };
    if target.join
        && events
            .iter()
            .any(|e| !matches!(e.as_ref(), "pull_request.opened" | "work_item.created"))
    {
        return Some(("join_on_event",
            "A route that joins a pull request to the card of the issue it closes handles only pull requests arriving: its `on` must be `pull_request.opened` alone.".to_owned(),
        ));
    }
    let phase = phase_key?;
    let board_id = &board.id;
    let Some(kind) = board.phase_kinds.get(phase) else {
        return Some((
            "unknown_phase",
            format!("Board \"{board_id}\" has no phase \"{phase}\"."),
        ));
    };
    if *kind != PhaseKind::Terminal {
        return None;
    }
    let restriction = if target.join {
        "a card a pull request joins can't move there."
    } else if places {
        "new cards can't land there."
    } else {
        return None;
    };
    Some((
        "terminal_phase",
        format!("Phase \"{phase}\" on board \"{board_id}\" is terminal; {restriction}"),
    ))
}

/// Lists a project's intake routes in position order, optionally only those targeting `board_key`.
/// `board_key` is the raw query value; validation follows the project check, as the vendor orders it.
/// The caller adds `canEdit`.
pub(super) async fn list_intake_routes(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: Option<&str>,
) -> Result<IntakeRouteList, IntakeRouteError> {
    if !project_exists(pool, org_id, project_id).await? {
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
    // Registry migrations must not read a partial projection while the original splits cards.
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run") {
        return Ok(IntakeRouteList::Delegate);
    }
    if split_migration_pending(pool, org_id, project_id).await? {
        return Ok(IntakeRouteList::Delegate);
    }

    // The filtered variant snapshots the stored routes before loading the board registry.
    let (boards, routes) = if let Some(key) = board_key {
        let routes = route_rows(pool, org_id, project_id, Some(key)).await?;
        (registry(pool, org_id, project_id).await?, routes)
    } else {
        let boards = registry(pool, org_id, project_id).await?;
        (boards, route_rows(pool, org_id, project_id, None).await?)
    };
    // The original sorts by position alone and leaves ties to its database scan.
    if routes
        .windows(2)
        .any(|items| items[0].position == items[1].position)
    {
        return Ok(IntakeRouteList::Delegate);
    }

    Ok(IntakeRouteList::Listed(present_routes(&boards, routes)))
}

pub(super) fn present_routes(boards: &[RegisteredBoard], routes: Vec<IntakeRoute>) -> Vec<Value> {
    let boards: HashMap<_, _> = boards
        .iter()
        .map(|board| (board.arrival.id.as_str(), &board.arrival))
        .collect();
    routes
        .into_iter()
        .map(|route| present(|id| boards.get(id).copied(), route))
        .collect()
}

pub(super) fn present_route(boards: &[RegisteredBoard], route: IntakeRoute) -> Value {
    present(
        |id| {
            boards
                .iter()
                .find(|board| board.arrival.id == id)
                .map(|board| &board.arrival)
        },
        route,
    )
}

macro_rules! select_rules {
    ($suffix:literal) => {
        concat!(
            "SELECT id::text AS id, name, enabled, position, when_condition, board_key, phase_key, on_events, \
                    join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated, move_to_board_key, \
                    revision, created_by, created_at, updated_by, updated_at \
             FROM factory_intake_routes WHERE org_id = $1 AND factory_project_id = $2 ",
            $suffix
        )
    };
}

/// Unlike a list or create, the single-rule read must not seed intake rules.
pub(super) async fn get_route<'e>(
    exec: impl Executor<'e, Database = Postgres>,
    org_id: &str,
    project_id: &str,
    id: &str,
) -> Result<Option<IntakeRoute>, IntakeRouteError> {
    let row = sqlx::query(select_rules!("AND id = $3::uuid"))
        .bind(org_id)
        .bind(project_id)
        .bind(id)
        .fetch_optional(exec)
        .await?;
    row.as_ref().map(IntakeRoute::from_row).transpose()
}

pub(super) async fn route_rows(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: Option<&str>,
) -> Result<Vec<IntakeRoute>, IntakeRouteError> {
    ensure(pool, org_id, project_id).await?;
    stored_routes(pool, org_id, project_id, board_key).await
}

/// Caller has already ensured the project's default rules. Allows a write to read through its lock.
pub(super) async fn stored_routes<'e>(
    exec: impl Executor<'e, Database = Postgres>,
    org_id: &str,
    project_id: &str,
    board_key: Option<&str>,
) -> Result<Vec<IntakeRoute>, IntakeRouteError> {
    let rows = sqlx::query(select_rules!("ORDER BY position"))
        .bind(org_id)
        .bind(project_id)
        .fetch_all(exec)
        .await?;

    rows.iter()
        .filter_map(|row| match row.try_get::<&str, _>("board_key") {
            Ok(key) if board_key.is_none_or(|filter| key == filter) => {
                Some(IntakeRoute::from_row(row))
            }
            Ok(_) => None,
            Err(error) => Some(Err(error.into())),
        })
        .collect::<Result<_, _>>()
}

/// Vendor `toIntakeRouteRecord` followed by `present()`: org and project ids dropped, `problems` added.
fn present<'a>(find_board: impl Fn(&str) -> Option<&'a ArrivalBoard>, route: IntakeRoute) -> Value {
    let problem = target_problem(
        find_board,
        route.target(),
        route.events(),
        route.pull_request_opened_moves_only(),
    )
    .map(|(_, message)| message);
    let moves_only = route.pull_request_opened_moves_only();
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(route.id));
    out.insert("name".to_owned(), json!(route.name));
    out.insert("enabled".to_owned(), json!(route.enabled));
    out.insert("position".to_owned(), json!(route.position));
    out.insert("when".to_owned(), route.when_condition);
    out.insert(
        "target".to_owned(),
        json!({
            "boardKey": route.board_key,
            "phaseKey": route.phase_key,
            "joinClosedIssue": route.join_closed_issue == Some(true),
            "moveToBoardKey": route.move_to_board_key,
        }),
    );
    out.insert("on".to_owned(), json!(route.on_events));
    if moves_only {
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
    Value::Object(out)
}
