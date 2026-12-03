//! Read, create, and conditionally edit or delete intake rules on a local Factory project.

use axum::body::{Body, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};

use super::factory_audit_write;
use super::factory_boards::current_rule_group;
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_order_routes::split_pending;
use super::factory_intake_order_store::{arrival_kinds, forget_derived_order, lock_order};
use super::factory_intake_registry::registry;
use super::factory_intake_route_edit_input::{Create, Patch, events_problem, parse, parse_create};
use super::factory_intake_route_reorder::Moves;
use super::factory_intake_rules::{
    DEFAULT_ROUTE_EVENTS, IntakeRoute, IntakeRouteError, RuleTarget, get_route, present_route,
    project_not_found_body, stored_routes, target_problem,
};
use super::factory_js_text::parse_expected_revision;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{
    Original, ProjectReads, add_cors, local_mutation_request, native_json, original,
    plain_loopback_request,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let method = request.method();
    if !(method == Method::GET && plain_loopback_request(&request)
        || matches!(*method, Method::PATCH | Method::DELETE)
            && can_write(&original, &storage, &request))
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path((project, id))) = path else {
        return original::proxy(State(original), request).await;
    };
    let pool = &storage.pool;
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                project_not_found_body(),
                request.headers(),
            );
        }
        Err(error) => return internal(error, request.headers()),
    }
    if !is_uuid(&id) {
        return Refusal::missing().response(request.headers());
    }
    match split_pending(pool, LOCAL, &project).await {
        Ok(false) => {}
        Ok(true) => return original::proxy(State(original), request).await,
        Err(error) => return internal(error, request.headers()),
    }
    if request.method() == Method::DELETE {
        return delete(pool, &project, &id, request).await;
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let result = if parts.method == Method::PATCH {
        let value = match read_body(body).await {
            Ok(value) => value,
            Err(refused) => return refused.response(headers),
        };
        let patch = match parse(&value) {
            Ok(input) => input,
            Err(message) => return Refusal::invalid(message).response(headers),
        };
        apply(pool, &project, &id, &patch, headers).await
    } else {
        read(pool, &project, &id).await
    };
    match result {
        Ok(Ok(value)) => native_json(StatusCode::OK, value, headers),
        Ok(Err(refused)) => refused.response(headers),
        Err(error) => internal(error, headers),
    }
}

pub(super) async fn create(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if !can_write(&original, &storage, &request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
    };
    let pool = &storage.pool;
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                project_not_found_body(),
                request.headers(),
            );
        }
        Err(error) => return internal(error, request.headers()),
    }
    match split_pending(pool, LOCAL, &project).await {
        Ok(false) => {}
        Ok(true) => return original::proxy(State(original), request).await,
        Err(error) => return internal(error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let value = match read_body(body).await {
        Ok(value) => value,
        Err(refused) => return refused.response(headers),
    };
    let input = match parse_create(&value) {
        Ok(input) => input,
        Err(message) => return Refusal::invalid(message).response(headers),
    };
    match add(pool, &project, &input, headers).await {
        Ok(Ok(value)) => native_json(StatusCode::CREATED, value, headers),
        Ok(Err(refused)) => refused.response(headers),
        Err(error) => internal(error, headers),
    }
}

fn can_write(original: &Original, storage: &ProjectReads, request: &Request) -> bool {
    storage.native_features
        && matches!(original, Original::Disabled)
        && local_mutation_request(request)
}

async fn read_body(body: Body) -> Result<Value, Refusal> {
    let bytes = to_bytes(body, BODY_LIMIT).await.map_err(|_| Refusal {
        status: StatusCode::PAYLOAD_TOO_LARGE,
        code: "Request body too large",
        message: None,
    })?;
    let text = String::from_utf8_lossy(&bytes);
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|_| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Invalid JSON body.",
        )
    })
}

struct Refusal {
    status: StatusCode,
    code: &'static str,
    message: Option<String>,
}

impl Refusal {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: Some(message.into()),
        }
    }

    fn missing() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "intake_route_not_found",
            message: None,
        }
    }

    fn invalid(message: String) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_intake_route",
            message,
        )
    }

    fn limit() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "intake_route_limit",
            "A board can have at most 100 intake rules; delete one first.",
        )
    }

    fn join_retired() -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "join_retired",
            "Pull requests link to the card of the issue they close on their own. Use a card-move rule on pull_request.opened to move that card.",
        )
    }

    fn response(self, headers: &HeaderMap) -> Response {
        let body = self.message.map_or_else(
            || json!({"error":self.code}),
            |message| json!({"error":self.code,"message":message}),
        );
        native_json(self.status, body, headers)
    }
}

fn internal(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native intake rule error: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

type ResultOrRefusal<T> = Result<Result<T, Refusal>, IntakeRouteError>;

async fn read(pool: &PgPool, project: &str, id: &str) -> ResultOrRefusal<Value> {
    let Some(route) = get_route(pool, LOCAL, project, id).await? else {
        return Ok(Err(Refusal::missing()));
    };
    respond(pool, project, route).await.map(Ok)
}

async fn respond(
    pool: &PgPool,
    project: &str,
    route: IntakeRoute,
) -> Result<Value, IntakeRouteError> {
    let boards = registry(pool, LOCAL, project).await?;
    Ok(json!({"intakeRoute":present_route(&boards, route)}))
}

async fn uses_intake_order(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    match std::env::var("FACTORY_INTAKE_EVALUATOR").as_deref() {
        Ok("intake-order") => Ok(true),
        Ok("route-list") => Ok(false),
        _ => {
            let evaluator: Option<Option<String>> = sqlx::query_scalar(
                "SELECT intake_evaluator FROM factory_intake_route_locks WHERE org_id = $1 AND factory_project_id = $2",
            ).bind(LOCAL).bind(project).fetch_optional(pool).await?;
            Ok(evaluator.flatten().as_deref() == Some("intake-order"))
        }
    }
}

async fn check_target(
    pool: &PgPool,
    project: &str,
    id: &str,
    patch: &Patch<'_>,
) -> ResultOrRefusal<()> {
    if patch.target.is_none() && patch.on.is_none() {
        return Ok(Ok(()));
    }
    let Some(route) = get_route(pool, LOCAL, project, id).await? else {
        return Ok(Err(Refusal::missing()));
    };
    let old_target = route.target();
    let target = patch.target.unwrap_or(old_target);
    if target.join && !old_target.join {
        return Ok(Err(Refusal::join_retired()));
    }
    if uses_intake_order(pool, project).await? && target.board != old_target.board {
        return Ok(Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "intake_route_board_fixed",
            format!(
                "This rule belongs to board \"{}\"; add a rule on the other board instead.",
                old_target.board
            ),
        )));
    }
    let moves_only = route.pull_request_opened_moves_only();
    if let Some(events) = &patch.on {
        validate_target(pool, project, target, events, moves_only).await
    } else {
        validate_target(pool, project, target, route.events(), moves_only).await
    }
}

async fn validate_target(
    pool: &PgPool,
    project: &str,
    target: RuleTarget<'_>,
    events: &[impl AsRef<str>],
    moves_only: bool,
) -> ResultOrRefusal<()> {
    let boards = registry(pool, LOCAL, project).await?;
    let find = |id: &str| {
        boards
            .iter()
            .find(|b| b.arrival.id == id)
            .map(|b| &b.arrival)
    };
    Ok(
        target_problem(find, target, events, moves_only).map_or(Ok(()), |(code, message)| {
            Err(Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                code,
                message,
            ))
        }),
    )
}

async fn apply(
    pool: &PgPool,
    project: &str,
    id: &str,
    patch: &Patch<'_>,
    headers: &HeaderMap,
) -> ResultOrRefusal<Value> {
    if let Err(refused) = check_target(pool, project, id, patch).await? {
        return Ok(Err(refused));
    }
    let mut tx = pool.begin().await?;
    let outcome = save(&mut tx, project, id, patch).await?;
    if let Err(refused) = outcome {
        tx.rollback().await?;
        return Ok(Err(refused));
    }
    tx.commit().await?;

    after_write(pool, project, id, "factory.intake_route.updated", headers).await
}

async fn after_write(
    pool: &PgPool,
    project: &str,
    id: &str,
    action: &'static str,
    headers: &HeaderMap,
) -> ResultOrRefusal<Value> {
    let route = get_route(pool, LOCAL, project, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    audit(pool, project, &route, action, headers).await;
    respond(pool, project, route).await.map(Ok)
}

async fn audit(
    pool: &PgPool,
    project: &str,
    route: &IntakeRoute,
    action: &'static str,
    headers: &HeaderMap,
) {
    let event = factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action,
        targets: json!([route.audit_target()]),
        metadata: json!({}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native intake rule audit failed: {error}");
    }
}

async fn delete(pool: &PgPool, project: &str, id: &str, request: Request) -> Response {
    let revision = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .find_map(|(key, value)| (key == "expectedRevision").then_some(value));
    let headers = request.headers();
    let expected_revision = match parse_expected_revision(revision.as_deref()) {
        Ok(revision) => revision,
        Err(message) => {
            return Refusal::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", message)
                .response(headers);
        }
    };
    match remove(pool, project, id, expected_revision, headers).await {
        Ok(Ok(())) => {
            let mut response = StatusCode::NO_CONTENT.into_response();
            add_cors(headers, response.headers_mut());
            response
        }
        Ok(Err(refused)) => refused.response(headers),
        Err(error) => internal(error, headers),
    }
}

async fn remove(
    pool: &PgPool,
    project: &str,
    id: &str,
    expected_revision: i64,
    headers: &HeaderMap,
) -> ResultOrRefusal<()> {
    // The route's preflight snapshot supplies the audit target, and a missing rule does not seed.
    let Some(before) = get_route(pool, LOCAL, project, id).await? else {
        return Ok(Err(Refusal::missing()));
    };
    ensure(pool, LOCAL, project).await?;
    let mut tx = pool.begin().await?;
    let revision = match locked_revision(&mut tx, project, id, expected_revision).await? {
        Ok(route) => route.revision(),
        Err(refused) => {
            tx.rollback().await?;
            return Ok(Err(refused));
        }
    };
    let result = sqlx::query(
        "DELETE FROM factory_intake_routes \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND revision = $4",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(id)
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound.into());
    }
    forget_derived_order(&mut tx, LOCAL, project).await?;
    tx.commit().await?;
    audit(
        pool,
        project,
        &before,
        "factory.intake_route.deleted",
        headers,
    )
    .await;
    Ok(Ok(()))
}

async fn locked_revision(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    id: &str,
    expected_revision: i64,
) -> ResultOrRefusal<IntakeRoute> {
    lock_order(tx, LOCAL, project).await?;
    let Some(route) = get_route(&mut **tx, LOCAL, project, id)
        .await?
        .filter(|route| route.id() == id)
    else {
        return Ok(Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "intake_route_not_found",
            format!("Intake route \"{id}\" does not exist in this project."),
        )));
    };
    if i64::from(route.revision()) != expected_revision {
        return Ok(Err(Refusal::new(
            StatusCode::CONFLICT,
            "revision_mismatch",
            format!(
                "Intake route \"{}\" is at revision {}, not {}; reload it and try again.",
                route.name(),
                route.revision(),
                expected_revision
            ),
        )));
    }
    Ok(Ok(route))
}

async fn save(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    id: &str,
    patch: &Patch<'_>,
) -> ResultOrRefusal<()> {
    let route = match locked_revision(tx, project, id, patch.expected_revision).await? {
        Ok(route) => route,
        Err(refused) => return Ok(Err(refused)),
    };
    if let Some(target) = patch
        .target
        .filter(|target| target.board != route.target().board)
    {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_intake_routes WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3",
        ).bind(LOCAL).bind(project).bind(target.board).fetch_one(&mut **tx).await?;
        if count >= 100 {
            return Ok(Err(Refusal::limit()));
        }
    }
    let when = Some(patch.when.unwrap_or_else(|| route.when()));
    let event_problem = patch.on.as_ref().map_or_else(
        || events_problem(route.events(), when),
        |events| events_problem(events, when),
    );
    if let Some(message) = event_problem {
        return Ok(Err(Refusal::invalid(message)));
    }

    let when = stored_condition(patch.when)?;
    let target = patch.target;
    let result = sqlx::query(
        "UPDATE factory_intake_routes SET name = COALESCE($4, name), enabled = COALESCE($5, enabled), \
           when_condition = CASE WHEN $6 THEN $7 ELSE when_condition END, \
           board_key = COALESCE($8, board_key), phase_key = CASE WHEN $8::text IS NOT NULL THEN $9 ELSE phase_key END, \
           join_closed_issue = COALESCE($10, join_closed_issue), \
           move_to_board_key = CASE WHEN $8::text IS NOT NULL THEN $11 ELSE move_to_board_key END, \
           on_events = COALESCE($12, on_events), \
           outsider_pull_requests_gated = CASE WHEN $13 THEN false ELSE outsider_pull_requests_gated END, \
           updated_by = $1, updated_at = date_trunc('milliseconds', clock_timestamp()), revision = revision + 1 \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND revision = $14",
    ).bind(LOCAL).bind(project).bind(id).bind(patch.name).bind(patch.enabled)
        .bind(patch.when.is_some()).bind(when).bind(target.map(|target| target.board))
        .bind(target.and_then(|target| target.phase)).bind(target.map(|target| target.join))
        .bind(target.and_then(|target| target.move_to)).bind(patch.on.as_ref().map(Json))
        .bind(patch.ungate).bind(route.revision()).execute(&mut **tx).await?;
    if result.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound.into());
    }
    forget_derived_order(tx, LOCAL, project).await?;
    Ok(Ok(()))
}

fn stored_condition(when: Option<&Value>) -> Result<Option<Json<Value>>, IntakeRouteError> {
    when.filter(|value| !value.is_null())
        .map(|value| {
            current_rule_group(value.clone())
                .map(Json)
                .map_err(|reason| IntakeRouteError::Malformed {
                    what: "checked rule predicate".to_owned(),
                    reason,
                })
        })
        .transpose()
}

async fn add(
    pool: &PgPool,
    project: &str,
    input: &Create<'_>,
    headers: &HeaderMap,
) -> ResultOrRefusal<Value> {
    if input.target.join {
        return Ok(Err(Refusal::join_retired()));
    }
    let events = input.on.as_deref().unwrap_or(DEFAULT_ROUTE_EVENTS);
    if let Err(refused) =
        validate_target(pool, project, input.target, events, input.moves_only).await?
    {
        return Ok(Err(refused));
    }
    if let Some(message) = events_problem(events, input.when) {
        return Ok(Err(Refusal::invalid(message)));
    }
    ensure(pool, LOCAL, project).await?;
    let mut tx = pool.begin().await?;
    lock_order(&mut tx, LOCAL, project).await?;
    let routes = stored_routes(&mut *tx, LOCAL, project, None).await?;
    if routes
        .iter()
        .filter(|route| route.target().board == input.target.board)
        .nth(99)
        .is_some()
    {
        tx.rollback().await?;
        return Ok(Err(Refusal::limit()));
    }
    let last = routes.last().map_or(-1, |route| route.position().max(-1));
    let position = next_position(last)?;
    let id = insert(&mut tx, project, input, position).await?;
    forget_derived_order(&mut tx, LOCAL, project).await?;
    if let Some(index) = insertion_index(&routes, arrival_kinds(events, input.moves_only)) {
        place_added(&mut tx, project, &id, position, &routes, index).await?;
    }
    tx.commit().await?;
    after_write(pool, project, &id, "factory.intake_route.created", headers).await
}

async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    input: &Create<'_>,
    position: i32,
) -> Result<String, IntakeRouteError> {
    let target = input.target;
    let id = sqlx::query_scalar(
        "INSERT INTO factory_intake_routes \
           (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key, \
            phase_key, on_events, join_closed_issue, opened_files_pull_requests, \
            outsider_pull_requests_gated, move_to_board_key, revision, created_by, updated_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, false, $10, $11, $12, 1, $1, $1, \
                 date_trunc('milliseconds', statement_timestamp()), date_trunc('milliseconds', statement_timestamp())) \
         RETURNING id::text",
    )
    .bind(LOCAL).bind(project).bind(input.name).bind(input.enabled).bind(position)
    .bind(stored_condition(input.when)?).bind(target.board).bind(target.phase)
    .bind(input.on.as_ref().map(Json)).bind((!input.moves_only).then_some(true))
    .bind(input.outsider_gated).bind(target.move_to)
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

fn next_position(position: i32) -> Result<i32, sqlx::Error> {
    position
        .checked_add(1)
        .ok_or_else(|| sqlx::Error::Protocol("intake route positions exhausted".into()))
}

/// Insert before the last of the first catch-alls, but only if every arrival kind has one.
fn insertion_index(
    routes: &[IntakeRoute],
    (mut issue, mut pull_request): (bool, bool),
) -> Option<usize> {
    if !issue && !pull_request {
        return None;
    }
    routes.iter().position(|route| {
        let (catches_issues, catches_pull_requests) = route.catch_all_kinds();
        issue &= !catches_issues;
        pull_request &= !catches_pull_requests;
        !issue && !pull_request
    })
}

async fn place_added(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    id: &str,
    appended: i32,
    routes: &[IntakeRoute],
    index: usize,
) -> Result<(), sqlx::Error> {
    let position = routes[index].position();
    let previous = index
        .checked_sub(1)
        .map_or(-1, |index| routes[index].position());
    if i64::from(position) - i64::from(previous) > 1 {
        let result = sqlx::query(
            "UPDATE factory_intake_routes SET position = $4, revision = 2, \
                 updated_at = date_trunc('milliseconds', clock_timestamp()) \
             WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND revision = 1",
        )
        .bind(LOCAL)
        .bind(project)
        .bind(id)
        .bind(position - 1)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        return Ok(());
    }
    let mut moves = Moves::default();
    moves.add(id, 1, appended, position);
    let mut slot = position;
    for route in &routes[index..] {
        slot = next_position(slot)?;
        moves.add(route.id(), route.revision(), route.position(), slot);
    }
    moves.persist(tx).await
}
