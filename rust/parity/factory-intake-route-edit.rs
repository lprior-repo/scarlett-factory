//! Read and conditionally update one stored intake rule on a local Factory project.

use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};

use super::factory_audit_write;
use super::factory_boards::current_rule_group;
use super::factory_intake_order_routes::split_pending;
use super::factory_intake_order_store::lock_order;
use super::factory_intake_registry::registry;
use super::factory_intake_route_edit_input::{Patch, events_problem, parse};
use super::factory_intake_rules::{
    IntakeRoute, IntakeRouteError, get_route, present_route, project_not_found_body, target_problem,
};
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{
    Original, ProjectReads, local_mutation_request, native_json, original, plain_loopback_request,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let patch = match *request.method() {
        Method::GET if plain_loopback_request(&request) => false,
        Method::PATCH
            if storage.native_features
                && matches!(original, Original::Disabled)
                && local_mutation_request(&request) =>
        {
            true
        }
        _ => return original::proxy(State(original), request).await,
    };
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
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let result = if patch {
        let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                headers,
            );
        };
        let text = String::from_utf8_lossy(&bytes);
        let Ok(value) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_request","message":"Invalid JSON body."}),
                headers,
            );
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
        return Ok(Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "join_retired",
            "Pull requests link to the card of the issue they close on their own. Use a card-move rule on pull_request.opened to move that card.",
        )));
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
    let boards = registry(pool, LOCAL, project).await?;
    let find = |id: &str| {
        boards
            .iter()
            .find(|b| b.arrival.id == id)
            .map(|b| &b.arrival)
    };
    let moves_only = route.pull_request_opened_moves_only();
    let problem = if let Some(events) = &patch.on {
        target_problem(find, target, events, moves_only)
    } else {
        target_problem(find, target, route.events(), moves_only)
    };
    Ok(problem.map_or(Ok(()), |(code, message)| {
        Err(Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message,
        ))
    }))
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

    let route = get_route(pool, LOCAL, project, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let event = factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.intake_route.updated",
        targets: json!([route.audit_target()]),
        metadata: json!({}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native intake rule audit failed: {error}");
    }
    respond(pool, project, route).await.map(Ok)
}

async fn save(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    id: &str,
    patch: &Patch<'_>,
) -> ResultOrRefusal<()> {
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
    if i64::from(route.revision()) != patch.expected_revision {
        return Ok(Err(Refusal::new(
            StatusCode::CONFLICT,
            "revision_mismatch",
            format!(
                "Intake route \"{}\" is at revision {}, not {}; reload it and try again.",
                route.name(),
                route.revision(),
                patch.expected_revision
            ),
        )));
    }
    if let Some(target) = patch
        .target
        .filter(|target| target.board != route.target().board)
    {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_intake_routes WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3",
        ).bind(LOCAL).bind(project).bind(target.board).fetch_one(&mut **tx).await?;
        if count >= 100 {
            return Ok(Err(Refusal::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "intake_route_limit",
                "A board can have at most 100 intake rules; delete one first.",
            )));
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

    let when = patch
        .when
        .filter(|value| !value.is_null())
        .map(|value| {
            current_rule_group(value.clone())
                .map(Json)
                .map_err(|reason| IntakeRouteError::Malformed {
                    what: "checked rule predicate".to_owned(),
                    reason,
                })
        })
        .transpose()?;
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
    sqlx::query(
        "UPDATE factory_intake_route_locks SET intake_order = NULL WHERE org_id = $1 AND factory_project_id = $2 AND intake_order_origin IS NULL",
    ).bind(LOCAL).bind(project).execute(&mut **tx).await?;
    Ok(Ok(()))
}
