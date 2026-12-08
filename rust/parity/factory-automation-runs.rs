//! Local automation ingress: validate the request, enqueue a skill decision, and audit once.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_audit_write::{self, Event};
use super::factory_automation_ingress::{self, Enqueue};
use super::factory_decision_list::{ReadError, stored_work_board_ready, work_roles};
use super::factory_intake_registry::{RegistryError, registry_snapshot};
use super::factory_js_text::{is_whitespace, parse_json_expected_revision};
use super::factory_metrics_storage::SplitWindow;
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::scoped_project_exists;
use super::factory_work_item_split_migration::copy_legacy_card;
use super::{Original, ProjectReads, native_json, original};

const LOCAL: &str = "local";
const ORCHESTRATOR: &str = "factory-external-orchestrator";
const BODY_LIMIT: usize = 4_718_592;
const NOT_FOUND: &str = "Work item not found";
const INVALID: &str = "invalid_automation_run_request";
const CARD: &str = "SELECT b.id::text AS id, COALESCE(b.board, 'work') AS board, b.work_item_id, w.title \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
      AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid";
const LEGACY_CARD: &str = "SELECT w.id::text AS id, COALESCE(w.board, 'work') AS board, w.id::text AS work_item_id, w.title \
    FROM work_items w WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid";

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    board: String,
    work_item_id: String,
    title: Option<String>,
}

enum Prepared {
    Ready { id: String, title: String },
    Missing,
    InvalidRole,
    Delegate,
}

struct Input<'a> {
    request_id: &'a str,
    revision: i64,
    role: &'a str,
    skill: &'a str,
    arguments: Option<&'a str>,
}

fn parse_input(body: &Value) -> Option<Input<'_>> {
    let body = body.as_object()?;
    if body.keys().any(|key| {
        !matches!(
            key.as_str(),
            "requestId" | "expectedRevision" | "role" | "skillName" | "arguments"
        )
    }) {
        return None;
    }
    let request_id = body.get("requestId")?.as_str()?.trim_matches(is_whitespace);
    if !is_uuid(request_id) {
        return None;
    }
    Some(Input {
        request_id,
        revision: parse_json_expected_revision(body.get("expectedRevision")).ok()?,
        role: bounded_trimmed(body.get("role")?, 32)?,
        skill: bounded_trimmed(body.get("skillName")?, 128)?,
        arguments: match body.get("arguments") {
            Some(value) => Some(bounded_trimmed(value, 4096)?),
            None => None,
        },
    })
}

fn bounded_trimmed(value: &Value, max: usize) -> Option<&str> {
    let value = value.as_str()?.trim_matches(is_whitespace);
    (!value.is_empty() && value.encode_utf16().take(max + 1).count() <= max).then_some(value)
}

#[derive(Debug, thiserror::Error)]
enum PrepareError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Read(#[from] ReadError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error("Board item {board_id} has no work item {work_item_id}.")]
    WorkItemMissing {
        board_id: String,
        work_item_id: String,
    },
}

async fn find_card(
    pool: &PgPool,
    legacy: bool,
    project: &str,
    card: &str,
) -> Result<Option<Card>, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    sqlx::query_as::<_, Card>(if legacy { LEGACY_CARD } else { CARD })
        .bind(LOCAL)
        .bind(project)
        .bind(card)
        .fetch_optional(&mut *connection)
        .await
}

async fn prepare(
    pool: &PgPool,
    window: &SplitWindow,
    project: &str,
    card: &str,
    role: &str,
) -> Result<Prepared, PrepareError> {
    // Dry-run serves cards from the legacy work_items table (Cards.findOne).
    let legacy = std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run");
    let mut card_row = find_card(pool, legacy, project, card).await?;
    // Cards.findOne copies a pending legacy card on its first miss, then looks it up again.
    if card_row.is_none()
        && !legacy
        && copy_legacy_card(pool, window, LOCAL, Some(project), card).await?
    {
        card_row = find_card(pool, legacy, project, card).await?;
    }
    let Some(card_row) = card_row else {
        return Ok(Prepared::Missing);
    };
    // joinCard throws when the board item has no work item row.
    let Some(title) = card_row.title else {
        return Err(PrepareError::WorkItemMissing {
            board_id: card_row.id,
            work_item_id: card_row.work_item_id,
        });
    };
    // automation-runs.js loads the boards, seeding the Work board, once the item is found.
    let snapshot = registry_snapshot(pool, LOCAL, project).await?;
    let mut connection = pool.acquire().await?;
    if !stored_work_board_ready(&mut connection, LOCAL, project).await? {
        return Ok(Prepared::Delegate);
    }
    if card_row.board != "work" {
        // boardSeatsRole: a non-Work board seats the role only through a working phase's runner.
        // An unseated one is a 400; a seated one commits.
        let seated = snapshot
            .compile()
            .into_iter()
            .find(|board| board.arrival.id == card_row.board)
            .is_some_and(|board| board.arrival.working_roles.contains(role));
        return Ok(if seated {
            Prepared::Ready {
                id: card_row.id,
                title,
            }
        } else {
            Prepared::InvalidRole
        });
    }
    // The built-in Work code board recognizes its historical lanes even when the
    // optional triage phase is absent. Other roles have to be a working-phase runner.
    if !matches!(role, "triage" | "plan" | "work" | "review")
        && !work_roles(&mut connection, LOCAL, project)
            .await?
            .values()
            .any(|context| context == role)
    {
        return Ok(Prepared::InvalidRole);
    }
    Ok(Prepared::Ready {
        id: card_row.id,
        title,
    })
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    // automation-runs.js:60-75 resolves the project before validating the work-item path.
    let Ok(Path((project, card))) = path else {
        return error(StatusCode::NOT_FOUND, NOT_FOUND, request.headers());
    };
    let project_exists = async {
        if !is_uuid(&project) {
            return Ok(false);
        }
        let mut conn = storage.pool.acquire().await?;
        scoped_project_exists(&mut conn, LOCAL, &project).await
    }
    .await;
    match project_exists {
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
    if !is_uuid(&card) {
        return error(StatusCode::NOT_FOUND, NOT_FOUND, request.headers());
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            &parts.headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(body) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body", &parts.headers);
    };
    let Some(input) = parse_input(&body) else {
        return error(StatusCode::BAD_REQUEST, INVALID, &parts.headers);
    };
    let (id, title) = match prepare(
        &storage.pool,
        &storage.split_window,
        &project,
        &card,
        input.role,
    )
    .await
    {
        Ok(Prepared::Ready { id, title }) => (id, title),
        Ok(Prepared::Missing) => return error(StatusCode::NOT_FOUND, NOT_FOUND, &parts.headers),
        Ok(Prepared::InvalidRole) => {
            return error(StatusCode::BAD_REQUEST, INVALID, &parts.headers);
        }
        Ok(Prepared::Delegate) => {
            // The state the native projection does not own is answered by the original, before
            // any decision is written here.
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        }
        Err(PrepareError::WorkItemMissing {
            board_id,
            work_item_id,
        }) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "internal_error",
                    "message": format!("Board item {board_id} has no work item {work_item_id}."),
                }),
                &parts.headers,
            );
        }
        Err(failure) => return internal(failure, &parts.headers),
    };
    let identity = format!("external-orchestrator:{}", input.request_id);
    let mut decision = json!({
        "type": "invokeSkill", "idempotencyKey": identity,
        "role": input.role, "skillName": input.skill,
    });
    if let Some(arguments) = input.arguments {
        decision["arguments"] = json!(arguments);
    }
    let enqueue = factory_automation_ingress::enqueue(
        &storage.pool,
        LOCAL,
        &project,
        &id,
        input.revision,
        &identity,
        &decision,
    )
    .await;
    let reply = match enqueue {
        Ok(Enqueue::Committed) => Reply::queued(false),
        Ok(Enqueue::Missing) => return error(StatusCode::NOT_FOUND, NOT_FOUND, &parts.headers),
        Ok(Enqueue::Stale) => Reply::rejected("stale", Some("stale")),
        Ok(Enqueue::Replayed(ref result)) => {
            if !replay_matches(result, &id, &identity, &decision) {
                Reply::rejected("replayed", Some("request_id_conflict"))
            } else if result["status"].as_str().unwrap_or("accepted") == "accepted" {
                Reply::queued(true)
            } else {
                Reply::rejected("replayed", result["code"].as_str())
            }
        }
        Err(failure) => return internal(failure, &parts.headers),
    };
    reply
        .respond(&storage.pool, &project, &id, &title, input, &parts.headers)
        .await
}

fn replay_matches(result: &Value, id: &str, identity: &str, decision: &Value) -> bool {
    if result
        .get("itemId")
        .is_some_and(|prior| !prior.is_null() && prior.as_str() != Some(id))
    {
        return false;
    }
    result["decisions"]
        .as_array()
        .and_then(|decisions| {
            decisions
                .iter()
                .find(|prior| prior["type"] == "invokeSkill" && prior["idempotencyKey"] == identity)
        })
        .is_some_and(|prior| {
            ["role", "skillName", "arguments"]
                .into_iter()
                .all(|name| prior[name] == decision[name])
        })
}

struct Reply<'a> {
    status: StatusCode,
    commit: &'static str,
    result: &'static str,
    action: &'static str,
    code: Option<&'a str>,
}

impl<'a> Reply<'a> {
    fn queued(replay: bool) -> Self {
        let (status, commit) = if replay {
            (StatusCode::OK, "replayed")
        } else {
            (StatusCode::ACCEPTED, "committed")
        };
        Self {
            status,
            commit,
            result: "accepted",
            action: "factory.run.queued",
            code: None,
        }
    }

    fn rejected(commit: &'static str, code: Option<&'a str>) -> Self {
        let status = if matches!(code, Some("stale" | "request_id_conflict")) {
            StatusCode::CONFLICT
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        Self {
            status,
            commit,
            result: "rejected",
            action: "factory.run.rejected",
            code,
        }
    }

    async fn respond(
        self,
        pool: &PgPool,
        project: &str,
        id: &str,
        title: &str,
        input: Input<'_>,
        headers: &HeaderMap,
    ) -> Response {
        let mut metadata = json!({
            "requestId": input.request_id, "role": input.role, "skillName": input.skill,
            "commitStatus": self.commit, "resultStatus": self.result,
        });
        if let Some(code) = self.code.filter(|code| !code.is_empty()) {
            metadata["code"] = json!(code);
        }
        let event = Event {
            org: LOCAL,
            actor: ORCHESTRATOR,
            project,
            action: self.action,
            targets: json!([{"type":"work_item","id":id,"name":title}]),
            metadata,
        };
        let key = format!("{}:{}", self.action, input.request_id);
        if let Err(failure) =
            factory_audit_write::record_system_once(pool, event, &key, headers).await
        {
            eprintln!("Native automation audit failed: {failure}");
        }
        let mut body =
            json!({"status": if self.result == "accepted" { self.commit } else { self.result }});
        if let Some(code) = self.code {
            body["code"] = json!(code);
        }
        body["requestId"] = json!(input.request_id);
        native_json(self.status, body, headers)
    }
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native automation ingress failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
