use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::audit_write::{self, Event};
use super::factory_automation_ingress::{self, Enqueue};
use super::decision_list::{ReadError, work_board_ready, work_roles};
use super::factory_js_text::{is_whitespace, parse_json_expected_revision};
use super::projects::is_uuid;
use super::work_item_reads::scoped_project_exists;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const ORCHESTRATOR: &str = "factory-external-orchestrator";
const BODY_LIMIT: usize = 4_718_592;
const NOT_FOUND: &str = "Work item not found";
const INVALID: &str = "invalid_automation_run_request";
const STORED_CONTEXTS: &str = "SELECT COALESCE(runner->>'context', 'work') \
    FROM board_phases WHERE org_id = $1 AND factory_project_id = $2 \
    AND board_key = $3 AND kind = 'working'";
const CARD: &str = "SELECT b.id::text AS id, b.work_item_id AS work_item_id, COALESCE(b.board, 'work') AS board, w.title \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
      AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid";

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    work_item_id: String,
    board: String,
    title: Option<String>,
}

enum Prepared {
    Ready { id: String, title: Option<String> },
    Missing,
    InvalidRole,
    Orphan { id: String, work_item_id: String },
    Unavailable,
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

async fn prepare(
    pool: &PgPool,
    project: &str,
    card: &str,
    role: &str,
) -> Result<Prepared, ReadError> {
    let mut connection = pool.acquire().await?;
    let card_row = sqlx::query_as::<_, Card>(CARD)
        .bind(LOCAL)
        .bind(project)
        .bind(card)
        .fetch_optional(&mut *connection)
        .await?;
    let Some(card_row) = card_row else {
        return Ok(Prepared::Missing);
    };
    let Some(title) = card_row.title else {
        return Ok(Prepared::Orphan {
            id: card_row.id,
            work_item_id: card_row.work_item_id,
        });
    };
    if !matches!(role, "work" | "review") {
        return Ok(Prepared::InvalidRole);
    }
    let seated = if card_row.board == "work" {
        if !work_board_ready(&mut connection, LOCAL, project).await? {
            return Ok(Prepared::Unavailable);
        }
        work_roles(&mut connection, LOCAL, project)
            .await?
            .values()
            .any(|context| context == role)
    } else {
        stored_contexts(&mut connection, project, &card_row.board)
            .await?
            .iter()
            .any(|context| context == role)
    };
    if !seated {
        return Ok(Prepared::InvalidRole);
    }
    Ok(Prepared::Ready {
        id: card_row.id,
        title: Some(title),
    })
}

async fn stored_contexts(
    connection: &mut PgConnection,
    project: &str,
    board: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let stored: bool = sqlx::query_scalar("SELECT to_regclass('board_phases') IS NOT NULL")
        .fetch_one(&mut *connection)
        .await?;
    if !stored {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(STORED_CONTEXTS)
        .bind(LOCAL)
        .bind(project)
        .bind(board)
        .fetch_all(connection)
        .await
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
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
    let identity = format!("external-orchestrator:{}", input.request_id);
    let mut decision = json!({
        "type": "invokeSkill", "idempotencyKey": identity,
        "role": input.role, "skillName": input.skill,
    });
    if let Some(arguments) = input.arguments {
        decision["arguments"] = json!(arguments);
    }
    let prior = prior_result(&storage.pool, &project, &identity).await;
    let prior = match prior {
        Ok(prior) => prior,
        Err(failure) => return internal(failure, &parts.headers),
    };
    if let Some(prior) = prior {
        let reply = replay_reply(&prior, &card, input.revision, &identity, &decision);
        let id = prior["itemId"].as_str().unwrap_or(&card).to_owned();
        return reply
            .respond(&storage.pool, &project, &id, None, input, &parts.headers)
            .await;
    }
    let prepared = prepare(&storage.pool, &project, &card, input.role).await;
    if !matches!(&prepared, Ok(Prepared::Ready { .. })) {
        let prior = prior_result(&storage.pool, &project, &identity).await;
        match prior {
            Ok(Some(result)) => {
                let reply = replay_reply(&result, &card, input.revision, &identity, &decision);
                let id = result["itemId"].as_str().unwrap_or(&card).to_owned();
                return reply
                    .respond(&storage.pool, &project, &id, None, input, &parts.headers)
                    .await;
            }
            Ok(None) => {}
            Err(failure) => return internal(failure, &parts.headers),
        }
    }
    let (id, title) = match prepared {
        Ok(Prepared::Ready { id, title }) => (id, title),
        Ok(Prepared::Missing) => return error(StatusCode::NOT_FOUND, NOT_FOUND, &parts.headers),
        Ok(Prepared::InvalidRole) => {
            return error(StatusCode::BAD_REQUEST, INVALID, &parts.headers);
        }
        Ok(Prepared::Orphan { id, work_item_id }) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "internal_error",
                    "message": format!("Board item {id} has no work item {work_item_id}."),
                }),
                &parts.headers,
            );
        }
        Ok(Prepared::Unavailable) => {
            return internal(
                "native automation ingress projection unavailable",
                &parts.headers,
            );
        }
        Err(failure) => return internal(failure, &parts.headers),
    };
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
        Ok(Enqueue::Refused) => Reply::rejected("committed", Some("plan_required")),
        Ok(Enqueue::Missing) => return error(StatusCode::NOT_FOUND, NOT_FOUND, &parts.headers),
        Ok(Enqueue::Stale) => Reply::rejected("stale", Some("stale")),
        Ok(Enqueue::Replayed(result)) => {
            replay_reply(&result, &id, input.revision, &identity, &decision)
        }
        Err(failure) => return internal(failure, &parts.headers),
    };
    reply
        .respond(
            &storage.pool,
            &project,
            &id,
            title.as_deref(),
            input,
            &parts.headers,
        )
        .await
}

async fn prior_result(
    pool: &PgPool,
    project: &str,
    identity: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT result FROM factory_rule_ingress \
         WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(identity)
    .fetch_optional(pool)
    .await
}

fn replay_reply(
    result: &Value,
    id: &str,
    revision: i64,
    identity: &str,
    decision: &Value,
) -> Reply<'static> {
    if !replay_matches(result, id, revision, identity, decision) {
        Reply::rejected("replayed", Some("request_id_conflict"))
    } else if result["status"].as_str().unwrap_or("accepted") == "accepted" {
        Reply::queued(true)
    } else if result["code"] == "plan_required" {
        Reply::rejected("replayed", Some("plan_required"))
    } else {
        Reply::rejected("replayed", None)
    }
}

fn replay_matches(
    result: &Value,
    id: &str,
    revision: i64,
    identity: &str,
    decision: &Value,
) -> bool {
    if result["revision"].as_i64() != Some(revision) {
        return false;
    }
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
        title: Option<&str>,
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
            audit_write::record_system_once(pool, event, &key, headers).await
        {
            tracing::error!("Native automation audit failed: {failure}");
        }
        let mut body =
            json!({"status": if self.result == "accepted" { self.commit } else { self.result }});
        if let Some(code) = self.code {
            body["code"] = json!(code);
            if code == "plan_required" {
                body["message"] = json!(scarlett_runtime::adapters::work_plan_admission::REFUSED);
            }
        }
        body["requestId"] = json!(input.request_id);
        native_json(self.status, body, headers)
    }
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!("Native automation ingress failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
