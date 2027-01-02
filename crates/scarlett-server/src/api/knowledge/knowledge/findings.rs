use super::common::{DbResult, Params, Tenant, bad_query, error, first, instance_exists, internal, json_response};
use super::graph_access::{readable_scopes, writable_scopes};
use axum::{body::to_bytes, extract::Request, http::{Method, StatusCode}, response::Response};
use scarlett_runtime::{knowledge::findings::{Access, Change, Direction, Failure}, knowledge_access::encode_scope_value};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

pub(super) async fn handle(pool: &PgPool, tenant: &Tenant, user: &str, request: Request, params: &Params) -> Response {
    match dispatch(pool, tenant, user, request, params).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

fn failure(cause: Failure) -> Response {
    let status = match cause {
        Failure::Invalid => StatusCode::BAD_REQUEST,
        Failure::Missing => StatusCode::NOT_FOUND,
        Failure::Forbidden => StatusCode::FORBIDDEN,
        Failure::Conflict => StatusCode::CONFLICT,
        Failure::Capacity => StatusCode::UNPROCESSABLE_ENTITY,
        Failure::Storage(cause) => return internal("Could not access engineering findings", cause),
    };
    error(status, cause.to_string())
}

async fn dispatch(pool: &PgPool, tenant: &Tenant, user: &str, request: Request, params: &Params) -> DbResult<Value> {
    let post = request.method() == Method::POST;
    if post && first(params, "setup") == Some("true") { return setup(pool, tenant, user).await; }
    if !instance_exists(pool, tenant).await? { return Err(error(StatusCode::NOT_FOUND, "Knowledge instance not found")); }
    let writable = writable_scopes(pool, tenant, user).await?;
    let scopes = if post { &writable } else { &readable_scopes(pool, tenant, user).await? };
    let access = Access { org: &tenant.org, project: &tenant.project, instance: &tenant.key, actor: user, scopes };
    if post {
        let body = to_bytes(request.into_body(), 32768).await.map_err(|_| bad_query("body", "Finding exceeds 32 KiB"))?;
        let change: Change = serde_json::from_slice(&body).map_err(|_| bad_query("body", "Invalid finding fields"))?;
        return access.change(pool, change).await.map_err(failure);
    }
    let Some(id) = first(params, "id") else {
        let mut log = access.log(pool).await.map_err(failure)?;
        log["writable"] = json!(writable);
        log["actor"] = json!(user);
        return Ok(log);
    };
    let root = Uuid::parse_str(id).map_err(|_| bad_query("id", "Invalid finding identifier"))?;
    let direction = match first(params, "direction") {
        Some("dependents") => Direction::Dependents,
        Some("why") => Direction::Why,
        _ => return Err(bad_query("direction", "Expected dependents or why")),
    };
    let depth = match first(params, "depth") {
        None => 3,
        Some(raw) => raw.parse::<u8>().ok().filter(|depth| (1..=8).contains(depth))
            .ok_or_else(|| bad_query("depth", "Expected depth from 1 to 8"))?,
    };
    let at = first(params, "at").map(|value| value.parse::<chrono::DateTime<chrono::Utc>>()
        .map_err(|_| bad_query("at", "Expected an ISO timestamp"))).transpose()?;
    access.trace(pool, root, direction, depth, at).await.map_err(failure)
}

async fn setup(pool: &PgPool, tenant: &Tenant, user: &str) -> DbResult<Value> {
    let failed = |cause| internal("Could not create engineering scope", cause);
    let mut tx = pool.begin().await.map_err(failed)?;
    let owner: Option<String> = sqlx::query_scalar("SELECT created_by FROM projects WHERE org_id=$1 AND id::text=$2 FOR UPDATE")
        .bind(&tenant.org).bind(&tenant.project).fetch_optional(&mut *tx).await.map_err(failed)?;
    if owner.as_deref() != Some(user) || tenant.key != "engineering" {
        return Err(error(StatusCode::FORBIDDEN, "Only the project owner can initialize engineering findings"));
    }
    let inserted = sqlx::query("INSERT INTO scarlett_knowledge_instances (org_id,project_id,knowledge_key,id)
        SELECT $1,$2,$3,$4 WHERE NOT EXISTS (SELECT 1 FROM scarlett_knowledge_instances WHERE org_id=$1 AND project_id=$2)
        ON CONFLICT DO NOTHING")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(Uuid::new_v4().to_string())
        .execute(&mut *tx).await.map_err(failed)?;
    if inserted.rows_affected() != 1 { return Err(error(StatusCode::CONFLICT, "A Knowledge instance already exists")); }
    sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config)
        VALUES ($1,$2,$3,'org:$orgId',$4)")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key)
        .bind(json!({"access":[{"principal":"self","role":"editor"}]})).execute(&mut *tx).await.map_err(failed)?;
    sqlx::query("INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,is_scope,address,declaration,name)
        VALUES ($1,$2,$3,'engineering','engineering',true,$4,'org:$orgId','Engineering')")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(format!("org:{}", encode_scope_value(&tenant.org)))
        .execute(&mut *tx).await.map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(json!({"initialized":true}))
}
