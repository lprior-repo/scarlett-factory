//! Native filing of local work directly into the Work board's Intake phase.

use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_decision_list::stored_projection_ready;
use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_bootstrap::ensure as ensure_intake_routes;
use super::factory_intake_order_compare::{
    ArrivalBoard, PhaseKind, landing_phase, match_order, match_route_list, no_match_reason,
};
use super::factory_intake_order_routes::routes as intake_routes;
use super::factory_intake_order_store::{read_order, uses_intake_order};
use super::factory_intake_registry::registry_snapshot;
use super::factory_projects::is_uuid;
use super::factory_work_item_create_source::Issue;
use super::factory_work_item_create_store::{Filing, Intent, Placement, enter_work_intake, file_work_card};
use super::factory_work_item_patch_input::parse_create;
use super::factory_work_item_patch_source::IssueProvider;
use super::factory_work_item_reads::scoped_project_exists;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // The outer request gate reproduces host/origin gating before dispatch (factory-router.rs:37-50; factory-request-gate.rs:271-297).
    if !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        // BoardWorkItemRoutes.#resolve rejects an invalid project path as 404 (board-work-items.js:116-121).
        return error(
            StatusCode::NOT_FOUND,
            "Project not found",
            request.headers(),
        );
    };
    match project_exists(&storage.pool, &project).await {
        Ok(true) => {}
        Ok(false) => {
            return error(
                StatusCode::NOT_FOUND,
                "Project not found",
                request.headers(),
            );
        }
        Err(failure) => return internal(failure, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(body) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body", headers);
    };
    let Some(input) = parse_create(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid_work_item", headers);
    };
    let registry = match registry_snapshot(&storage.pool, LOCAL, &project).await {
        Ok(registry) => registry,
        Err(failure) => return internal(failure, headers),
    };
    let can_file = registry.prepared && !registry.keeps_review_placements();
    let boards = registry.compile();
    let explicit_board = input.get("board").and_then(Value::as_str);
    let (board_key, route_id, route_phase) = if let Some(board_key) = explicit_board {
        (board_key.to_owned(), None, None)
    } else {
        let arrivals = boards
            .iter()
            .map(|board| board.arrival.clone())
            .collect::<Vec<_>>();
        match resolve_implicit_board(&storage.pool, &project, &arrivals, &input).await {
            Ok(ImplicitBoard::Placed {
                board,
                phase,
                route_id,
            }) => {
                if input.get("stages").is_some() {
                    (board, None, None)
                } else {
                    (board, route_id, Some(phase))
                }
            }
            Ok(ImplicitBoard::NotRouted(reason)) => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({
                        "error":"intake_board_required",
                        "message":format!("{reason} Pick the board to file it on.")
                    }),
                    headers,
                );
            }
            Err(failure) => return internal(failure, headers),
        }
    };
    // Mirrors create-work-item.js:69-74.
    let Some(board) = boards.iter().find(|board| board.arrival.id == board_key) else {
        return native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_board", "message":format!("Board '{board_key}' is not installed.")}),
            headers,
        );
    };
    let initial = &board.arrival.initial_phase;
    if route_phase
        .as_deref()
        .is_some_and(|phase| phase != initial.as_str())
    {
        // Non-initial intake placement uses the second governed move in create-work-item.js:188-215.
        return original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
        .await;
    }
    // Mirrors create-work-item.js:75-80.
    if let Some(stages) = input.get("stages").and_then(Value::as_array)
        && (stages.len() != 1 || stages[0] != *initial)
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"governed_transition_required", "message":format!(
                "New work items must enter through the '{initial}' phase of board '{board_key}'."
            )}),
            headers,
        );
    }
    // Shipped create-work-item.js:69-97 supports every registered board and provider adapter;
    // this native store currently covers Work plus GitHub/GitLab issue sources.
    if !can_file
        || board_key != "work"
        || initial != "intake"
        || board.arrival.phase_kinds.get(initial) != Some(&PhaseKind::Resting)
        || input
            .get("externalSource")
            .is_some_and(|source| !source.is_null() && Issue::parse(source).is_none())
    {
        return original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
        .await;
    }
    let ready = async {
        let mut connection = storage.pool.acquire().await?;
        stored_projection_ready(&mut connection, LOCAL, &project).await
    }
    .await;
    match ready {
        Ok(true) => {}
        Ok(false) => {
            // Native filing is not safe during split migration; the shipped path copies legacy
            // parents first (base.js:1020-1025; split-migration.js:63-124).
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        }
        Err(failure) => return internal(failure, headers),
    }
    let written = match file_work_card(
        &storage.pool,
        &storage.split_window,
        LOCAL,
        LOCAL,
        &project,
        Intent::Manual,
        input,
    )
    .await
    {
        Ok(Placement::Written(written)) => written,
        Ok(Placement::OutsideContract) => {
            // Unrecognized upsert/reuse identities remain on the shipped path (create-work-item.js:86-101).
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        }
        // The shipped route maps WorkItemRelationError to 400 (board-work-items.js:293-297).
        Ok(Placement::InvalidParent(message)) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_work_item_relation", "message": message}),
                headers,
            );
        }
        Err(failure) => return internal(failure, headers),
    };
    // The shipped handler stamps the route ID before initial entry (create-work-item.js:124-140).
    if let (Some(route_id), Filing::New(id)) = (route_id.as_deref(), &written)
        && let Err(failure) = stamp_intake_route(&storage.pool, LOCAL, &project, id, route_id).await
    {
        return internal(failure, headers);
    }
    if let Err(failure) = bump_board_version(&storage.pool, LOCAL, &project).await {
        return internal(failure, headers);
    }
    feed.touch(&project);
    let id = match written {
        Filing::New(id) => id,
        Filing::Reused { item, fields } => {
            audit(
                &storage.pool,
                &project,
                &item,
                "factory.work_item.updated",
                json!({"fields":fields}),
                headers,
            )
            .await;
            return native_json(StatusCode::OK, json!({"workItem":item}), headers);
        }
    };
    let item = match enter_work_intake(&storage.pool, LOCAL, &project, &id).await {
        Ok(Some(item)) => item,
        Ok(None) => {
            return native_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"status":"rejected", "code":"invalid_transition", "reason":"Work item not found."}),
                headers,
            );
        }
        Err(failure) => return internal(failure, headers),
    };
    audit(
        &storage.pool,
        &project,
        &item,
        "factory.work_item.created",
        json!({"externalSource":item["externalSource"], "stages":item["stages"]}),
        headers,
    )
    .await;
    native_json(StatusCode::OK, json!({"workItem":item}), headers)
}

enum ImplicitBoard {
    Placed {
        board: String,
        phase: String,
        route_id: Option<String>,
    },
    NotRouted(String),
}

// Mirrors shipped boards/intake-routing.js:126-140,326-350 and
// work-items/create-work-item.js:26-80.
async fn resolve_implicit_board(
    pool: &PgPool,
    project: &str,
    boards: &[ArrivalBoard],
    input: &Map<String, Value>,
) -> Result<ImplicitBoard, String> {
    // Shipped storage seeds its default rules before route reads; its catch-all is a real route.
    // node_modules/@mastra/factory/dist/storage/domains/boards/base.js:731-800;
    // node_modules/@mastra/factory/dist/boards/work-routes.js:297-350.
    ensure_intake_routes(pool, LOCAL, project)
        .await
        .map_err(|error| error.to_string())?;
    let rules = intake_routes(pool, LOCAL, project)
        .await
        .map_err(|error| error.to_string())?;
    let facts = create_facts(input);
    let registry_keys = boards
        .iter()
        .map(|board| board.id.clone())
        .collect::<Vec<_>>();
    let routed = if uses_intake_order(pool, LOCAL, project)
        .await
        .map_err(|error| error.to_string())?
    {
        let order = read_order(pool, LOCAL, project, &registry_keys)
            .await
            .map_err(|error| error.to_string())?;
        let checked = order
            .board_keys
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        match match_order(&rules, &checked, boards, &facts) {
            Some((route, board)) => placed(route, board),
            None => ImplicitBoard::NotRouted(no_match_reason(&checked)),
        }
    } else if let Some((route, board)) = match_route_list(&rules, boards, &facts) {
        placed(route, board)
    } else if let Some(board) = boards
        .iter()
        .find(|board| board.id == "work")
        .or_else(|| boards.first())
    {
        ImplicitBoard::Placed {
            board: board.id.clone(),
            phase: board.initial_phase.clone(),
            route_id: None,
        }
    } else {
        ImplicitBoard::NotRouted("The project has no board to take it.".to_owned())
    };
    Ok(routed)
}

fn placed(
    route: &super::factory_intake_order_compare::ArrivalRule,
    board: &ArrivalBoard,
) -> ImplicitBoard {
    ImplicitBoard::Placed {
        board: board.id.clone(),
        phase: landing_phase(board, route.target.phase_key.as_deref()).to_owned(),
        route_id: Some(route.id.clone()),
    }
}

fn create_facts(input: &Map<String, Value>) -> Map<String, Value> {
    let metadata = input.get("metadata").and_then(Value::as_object);
    let issue_source = input
        .get("externalSource")
        .filter(|source| source["type"] == "issue")
        .and_then(|source| {
            IssueProvider::parse(source["integrationId"].as_str()?)
                .map(|provider| (source, provider))
        });
    let mut facts = Map::new();
    facts.insert(
        "item.title".into(),
        input.get("title").cloned().unwrap_or(Value::Null),
    );
    facts.insert(
        "item.labels".into(),
        Value::Array(
            metadata
                .and_then(|metadata| metadata.get("labels"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|label| Value::String(label.to_owned()))
                .collect(),
        ),
    );
    let assignees = metadata
        .and_then(|metadata| metadata.get("assignees"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|assignee| Value::String(assignee.to_owned()))
        .collect::<Vec<_>>();
    let assignees = if !assignees.is_empty() {
        assignees
    } else {
        metadata
            .and_then(|metadata| metadata.get("assignee"))
            .and_then(Value::as_str)
            .map(|assignee| vec![Value::String(assignee.to_owned())])
            .unwrap_or_default()
    };
    facts.insert("item.assignees".into(), Value::Array(assignees));
    let trusted = metadata.is_some_and(|metadata| {
        metadata.get("authorTrusted") == Some(&Value::Bool(true))
            || metadata.get("factoryAuthored") == Some(&Value::Bool(true))
    });
    facts.insert("item.trusted".into(), Value::Bool(trusted));
    facts.insert("item.hasPullRequest".into(), Value::Bool(false));
    facts.insert("item.hasIssue".into(), Value::Bool(false));
    if let Some((source, provider)) = issue_source {
        let integration = provider.integration();
        let source_facts = provider.facts(source["url"].as_str(), metadata);
        facts.insert("source.kind".into(), Value::String("issue".into()));
        facts.insert(
            "source.integration".into(),
            Value::String(integration.to_owned()),
        );
        facts.insert(
            "source.provider".into(),
            Value::String(integration.to_owned()),
        );
        let key = source_facts.key;
        if let Some(key) = key.as_ref() {
            facts.insert("item.key".into(), Value::String(key.clone()));
            if let Some(repository) = key.split_once('#').map(|(repository, _)| repository) {
                facts.insert(
                    "source.repository".into(),
                    Value::String(repository.to_owned()),
                );
            }
        }
        if let Some(state) = source_facts.state {
            facts.insert("item.state".into(), Value::String(state.to_owned()));
        }
        if let Some(author) = source_facts.author {
            facts.insert("item.author".into(), Value::String(author.to_owned()));
        }
        facts.insert(
            "item.labels".into(),
            Value::Array(
                source_facts
                    .labels
                    .into_iter()
                    .map(|label| Value::String(label.to_owned()))
                    .collect(),
            ),
        );
    } else if let Some(metadata) = metadata {
        for (fact, key) in [
            ("item.author", "author"),
            ("item.key", "key"),
            ("item.state", "state"),
        ] {
            if let Some(value) = metadata.get(key).and_then(Value::as_str) {
                facts.insert(fact.into(), Value::String(value.to_owned()));
            }
        }
    }
    facts
}

async fn stamp_intake_route(
    pool: &PgPool,
    org: &str,
    project: &str,
    item: &str,
    route: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_board_items SET metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object('intakeRouteId', $4), \
         revision = revision + 1, updated_at = date_trunc('milliseconds', statement_timestamp()), \
         changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
    )
    .bind(org)
    .bind(project)
    .bind(item)
    .bind(route)
    .execute(pool)
    .await?;
    Ok(())
}
async fn project_exists(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(false);
    }
    let mut connection = pool.acquire().await?;
    scoped_project_exists(&mut connection, LOCAL, project).await
}

async fn audit(
    pool: &PgPool,
    project: &str,
    item: &Value,
    action: &str,
    metadata: Value,
    headers: &HeaderMap,
) {
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action,
        targets: json!([{"type":"work_item", "id":item["id"], "name":item["title"]}]),
        metadata,
    };
    if let Err(failure) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native work-item creation audit failed: {failure}");
    }
}

fn error(status: StatusCode, error: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":error}), headers)
}

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native work-item creation failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
