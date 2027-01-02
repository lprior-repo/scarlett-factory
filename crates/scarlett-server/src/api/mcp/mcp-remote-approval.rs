use super::{Failure, MAX_BODY, Request, Scope, Uuid};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::types::Json;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(in crate::units) struct ApprovedCall(Uuid);

impl ApprovedCall {
    pub(in crate::units) fn new(id: Uuid) -> Self {
        Self(id)
    }
}

pub(super) struct Intent<'a> {
    scope: &'a Scope,
    actor: String,
    client: &'a str,
    server: &'a str,
    version: &'a str,
    tool: String,
}

impl<'a> Intent<'a> {
    pub(super) fn new(scope: &'a Scope, client: &'a str, server: &'a str, version: &'a str, tool: String) -> Self {
        Self { scope, actor: scope.identity(), client, server, version, tool }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    #[serde(default)]
    data: Map<String, Value>,
    approval_id: Option<Uuid>,
}

pub(super) struct Call {
    pub(super) tool: String,
    pub(super) arguments: Map<String, Value>,
}

pub(super) async fn admit(request: Request, intent: Intent<'_>) -> Result<(Call, Uuid), Failure> {
    let trusted = request.extensions().get::<ApprovedCall>().copied();
    let confirmed = request.headers().get("x-scarlett-mcp-approval")
        .is_some_and(|value| value == "approve");
    let bytes = tokio::time::timeout(Duration::from_secs(10), axum::body::to_bytes(request.into_body(), MAX_BODY))
        .await.map_err(|_| Failure::Invalid)?.map_err(|_| Failure::Invalid)?;
    let input: Input = serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)?;
    let binding = Json(json!([intent.client, intent.server, intent.version, intent.tool, input.data]));
    let id = match (trusted, input.approval_id, confirmed) {
        (Some(ApprovedCall(id)), None, false) => id,
        (None, None, false) => return Err(Failure::ApprovalRequired(create(&intent, binding).await?)),
        (None, Some(id), true) => consume(&intent, binding, id).await?,
        _ => return Err(Failure::ApprovalInvalid),
    };
    Ok((Call { tool: intent.tool, arguments: input.data }, id))
}

async fn create(intent: &Intent<'_>, binding: Json<Value>) -> Result<Uuid, Failure> {
    let id = Uuid::new_v4();
    let project = &intent.scope.project;
    let mut tx = intent.scope.pool.begin().await.map_err(|_| Failure::Database)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("mcp-approval:{}:{}:{}", project.org_id, project.project_id, intent.actor))
        .execute(&mut *tx).await.map_err(|_| Failure::Database)?;
    sqlx::query("DELETE FROM scarlett_mcp_remote_approvals WHERE org_id=$1 AND project_id=$2 AND actor_id=$3 AND expires_at<=now()")
        .bind(&project.org_id).bind(&project.project_id).bind(&intent.actor)
        .execute(&mut *tx).await.map_err(|_| Failure::Database)?;
    let result = sqlx::query(
        "INSERT INTO scarlett_mcp_remote_approvals (id,org_id,project_id,actor_id,binding,expires_at)
         SELECT $1,$2,$3,$4,$5,now()+interval '10 minutes' WHERE (
             SELECT count(*) FROM scarlett_mcp_remote_approvals WHERE org_id=$2 AND project_id=$3 AND actor_id=$4
         ) < 64",
    )
    .bind(id).bind(&project.org_id).bind(&project.project_id).bind(&intent.actor).bind(binding)
    .execute(&mut *tx).await.map_err(|_| Failure::Database)?;
    tx.commit().await.map_err(|_| Failure::Database)?;
    if result.rows_affected() == 1 { Ok(id) } else { Err(Failure::Busy) }
}

async fn consume(intent: &Intent<'_>, binding: Json<Value>, id: Uuid) -> Result<Uuid, Failure> {
    let project = &intent.scope.project;
    let result = sqlx::query(
        "UPDATE scarlett_mcp_remote_approvals SET consumed_at=now()
         WHERE id=$1 AND org_id=$2 AND project_id=$3 AND actor_id=$4 AND binding=$5
           AND expires_at>now() AND consumed_at IS NULL",
    )
    .bind(id).bind(&project.org_id).bind(&project.project_id).bind(&intent.actor).bind(binding)
    .execute(&intent.scope.pool).await.map_err(|_| Failure::Database)?;
    if result.rows_affected() == 1 { Ok(id) } else { Err(Failure::ApprovalInvalid) }
}
