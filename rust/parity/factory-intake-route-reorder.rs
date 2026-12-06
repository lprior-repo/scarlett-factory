//! Local `POST /web/factory/projects/:id/intake-routes/reorder`.

use std::collections::{HashMap, HashSet};

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::factory_audit_write;
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_order_input::{type_error, unrecognized_keys};
use super::factory_intake_order_store::{forget_derived_order, lock_order};
use super::factory_intake_registry::registry;
use super::factory_intake_route_edit;
use super::factory_intake_rules::{
    IntakeRouteError, present_routes, project_not_found_body, route_rows,
};
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, native_json, original};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
const MAX_PROJECT_ROUTES: usize = 10_000;
const MAX_BOARD_ROUTES: usize = 100;
const MAX_BOARD_KEY: usize = 128;
const UUID_ERROR: &str = "Invalid string: must match pattern /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/";

struct Reorder<'a> {
    board_key: Option<&'a str>,
    ids: Vec<&'a str>,
}

fn parse(value: &Value) -> Result<Reorder<'_>, String> {
    let Some(object) = value.as_object() else {
        return Err(type_error("object", value));
    };
    let mut messages = Vec::new();
    let mut invalid_type = false;
    let mut board_key = None;
    if let Some(value) = object.get("boardKey") {
        if let Some(key) = value.as_str() {
            match key.chars().take(MAX_BOARD_KEY + 1).count() {
                0 => messages
                    .push("boardKey: Too small: expected string to have >=1 characters".to_owned()),
                1..=MAX_BOARD_KEY => {}
                _ => messages.push(format!(
                    "boardKey: Too big: expected string to have <={MAX_BOARD_KEY} characters"
                )),
            }
            board_key = Some(key);
        } else {
            invalid_type = true;
            messages.push(format!("boardKey: {}", type_error("string", value)));
        }
    }

    let mut ids = Vec::new();
    if let Some(items) = object.get("ids").and_then(Value::as_array) {
        ids.reserve(items.len().min(MAX_PROJECT_ROUTES));
        for (index, item) in items.iter().enumerate() {
            if let Some(id) = item.as_str() {
                if !is_uuid(id) {
                    messages.push(format!("ids.{index}: {UUID_ERROR}"));
                }
                ids.push(id);
            } else {
                messages.push(format!("ids.{index}: {}", type_error("string", item)));
            }
        }
        if items.is_empty() {
            messages.push("ids: Too small: expected array to have >=1 items".to_owned());
        } else if items.len() > MAX_PROJECT_ROUTES {
            messages.push(format!(
                "ids: Too big: expected array to have <={MAX_PROJECT_ROUTES} items"
            ));
        }
        if ids.len() == items.len() {
            let mut unique = HashSet::with_capacity(ids.len());
            if !ids.iter().all(|id| unique.insert(*id)) {
                messages.push("ids: Each route may appear only once.".to_owned());
            }
        } else {
            invalid_type = true;
        }
    } else {
        invalid_type = true;
        let problem = object.get("ids").map_or_else(
            || "Invalid input: expected array, received undefined".to_owned(),
            |value| type_error("array", value),
        );
        messages.push(format!("ids: {problem}"));
    }
    if let Some(message) = unrecognized_keys(object, &["boardKey", "ids"]) {
        messages.push(message);
        invalid_type = true;
    }
    if !invalid_type && board_key.is_some() && ids.len() > MAX_BOARD_ROUTES {
        messages.push(format!(
            "ids: A board has at most {MAX_BOARD_ROUTES} intake rules."
        ));
    }
    if messages.is_empty() {
        Ok(Reorder { board_key, ids })
    } else {
        Err(messages.join("; "))
    }
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if matches!(&original, Original::Comparison(_)) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        // intake-routes.js:57-77 returns Project not found for an invalid project path.
        return native_json(
            StatusCode::NOT_FOUND,
            project_not_found_body(),
            request.headers(),
        );
    };
    if request.method() != Method::POST {
        // Only POST is the reorder route (intake-routes.js:466-479). Hono matches every other
        // method on `.../intake-routes/reorder` to `.../intake-routes/{routeId}` with
        // routeId "reorder" (intake-routes.js:480-541): project first, then the non-UUID id
        // refusal.
        return factory_intake_route_edit::handle(
            State(original),
            Extension(storage),
            Ok(Path((project, "reorder".to_owned()))),
            request,
        )
        .await;
    }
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
        Err(error) => return write_error(error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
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
    let input = match parse(&value) {
        Ok(input) => input,
        Err(message) => {
            return native_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"error":"invalid_intake_route","message":message}),
                headers,
            );
        }
    };
    match apply(pool, &project, &input, headers).await {
        Ok(Some(body)) => native_json(StatusCode::OK, body, headers),
        Ok(None) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"intake_route_set_mismatch","message":set_mismatch(input.board_key)}),
            headers,
        ),
        Err(error) => write_error(error, headers),
    }
}

fn set_mismatch(board: Option<&str>) -> String {
    match board {
        Some(board) => format!("The order must list every intake rule of board \"{board}\" exactly once; reload the rules and try again."),
        None => "The order must list every intake route of the project exactly once; reload the routes and try again.".to_owned(),
    }
}

fn write_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native intake route reorder error: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

async fn apply(
    pool: &PgPool,
    project: &str,
    input: &Reorder<'_>,
    headers: &HeaderMap,
) -> Result<Option<Value>, IntakeRouteError> {
    ensure(pool, LOCAL, project).await?;
    let mut transaction = pool.begin().await?;
    lock_order(&mut transaction, LOCAL, project).await?;
    let scoped = sqlx::query_as::<_, Slot>(
        "SELECT id::text AS id, position, revision FROM factory_intake_routes \
         WHERE org_id = $1 AND factory_project_id = $2 AND ($3::text IS NULL OR board_key = $3) \
         ORDER BY position",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(input.board_key)
    .fetch_all(&mut *transaction)
    .await?;
    let Some(moves) = permutation(&scoped, input) else {
        transaction.rollback().await?;
        return Ok(None);
    };
    moves.persist(&mut transaction).await?;
    forget_derived_order(&mut transaction, LOCAL, project).await?;
    transaction.commit().await?;

    let routes = route_rows(pool, LOCAL, project, input.board_key).await?;
    let targets = routes.iter().map(|route| route.audit_target()).collect();
    let event = factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.intake_route.reordered",
        targets: Value::Array(targets),
        metadata: json!({}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native intake route reorder audit failed: {error}");
    }
    let boards = registry(pool, LOCAL, project).await?;
    Ok(Some(
        json!({"intakeRoutes":present_routes(&boards, routes),"canEdit":true}),
    ))
}

#[derive(sqlx::FromRow)]
struct Slot {
    id: String,
    position: i32,
    revision: i32,
}

#[derive(Default)]
pub(super) struct Moves<'a> {
    ids: Vec<&'a str>,
    revisions: Vec<i32>,
    positions: Vec<i32>,
}

/// A board trades its existing slots; a project reorder fills consecutive positions from zero.
fn permutation<'a>(slots: &[Slot], input: &Reorder<'a>) -> Option<Moves<'a>> {
    if slots.len() != input.ids.len() {
        return None;
    }
    let mut old: HashMap<_, _> = slots.iter().map(|slot| (slot.id.as_str(), slot)).collect();
    let mut moves = Moves::default();
    for (index, &id) in input.ids.iter().enumerate() {
        let prior = old.remove(id)?;
        let position = if input.board_key.is_some() {
            slots[index].position
        } else {
            i32::try_from(index).ok()?
        };
        moves.add(id, prior.revision, prior.position, position);
    }
    Some(moves)
}

impl<'a> Moves<'a> {
    pub(super) fn add(&mut self, id: &'a str, revision: i32, before: i32, after: i32) {
        if before != after {
            self.ids.push(id);
            self.revisions.push(revision);
            self.positions.push(after);
        }
    }

    pub(super) async fn persist(self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        if self.ids.is_empty() {
            return Ok(());
        }
        // Park moved rows under negative slots before writing final positions so the project's
        // position index accepts swaps. Increment revision and set the actor only when parking.
        let parked = sqlx::query(
            "UPDATE factory_intake_routes AS route \
             SET position = -moved.ordinality::int, revision = route.revision + 1, updated_by = $3, \
                 updated_at = date_trunc('milliseconds', statement_timestamp()) \
             FROM unnest($1::text[], $2::int[]) WITH ORDINALITY AS moved(id, revision, ordinality) \
             WHERE route.id = moved.id::uuid AND route.revision = moved.revision",
        )
        .bind(&self.ids)
        .bind(&self.revisions)
        .bind(LOCAL)
        .execute(&mut *connection)
        .await?;
        if parked.rows_affected() != self.ids.len() as u64 {
            return Err(sqlx::Error::RowNotFound);
        }
        let placed = sqlx::query(
            "UPDATE factory_intake_routes AS route SET position = moved.position \
             FROM unnest($1::text[], $2::int[], $3::int[]) AS moved(id, revision, position) \
             WHERE route.id = moved.id::uuid AND route.revision = moved.revision + 1",
        )
        .bind(&self.ids)
        .bind(&self.revisions)
        .bind(&self.positions)
        .execute(connection)
        .await?;
        if placed.rows_affected() != self.ids.len() as u64 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }
}
