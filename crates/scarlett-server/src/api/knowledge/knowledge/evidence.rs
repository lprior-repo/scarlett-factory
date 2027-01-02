use super::common::{DbResult, Tenant, error, internal, json_response, string};
use super::graph_access::{readable_pages, readable_scopes, writable_scopes};
use axum::{body::to_bytes, extract::Request, http::StatusCode, response::Response};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Link {
    source_page_id: String,
    target_page_id: String,
    kind: LinkKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LinkKind { DependsOn, Evidence }

impl LinkKind {
    fn as_str(&self) -> &'static str {
        match self { Self::DependsOn => "depends_on", Self::Evidence => "evidence" }
    }
}

pub(super) async fn write(pool: &PgPool, tenant: &Tenant, user: &str, request: Request) -> Response {
    match write_result(pool, tenant, user, request).await {
        Ok(()) => json_response(StatusCode::CREATED, json!({"created":true})),
        Err(response) => response,
    }
}

async fn write_result(pool: &PgPool, tenant: &Tenant, user: &str, request: Request) -> DbResult<()> {
    let bytes = to_bytes(request.into_body(), 4096).await
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid evidence link body"))?;
    let link: Link = serde_json::from_slice(&bytes)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid evidence link body"))?;
    if [&link.source_page_id, &link.target_page_id].iter().any(|id| id.is_empty() || id.len() > 512)
        || link.source_page_id == link.target_page_id {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid evidence link pages"));
    }
    let allowed = writable_scopes(pool, tenant, user).await?;
    let ids = vec![link.source_page_id.clone(), link.target_page_id.clone()];
    if readable_pages(pool, tenant, &ids, &allowed).await?.len() != 2 {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found or not writable"));
    }
    sqlx::query("INSERT INTO scarlett_knowledge_evidence_links (org_id,project_id,instance_key,source_page_id,target_page_id,kind) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key)
        .bind(&link.source_page_id).bind(&link.target_page_id).bind(link.kind.as_str())
        .execute(pool).await.map_err(|cause| internal("Error writing evidence link", cause))?;
    Ok(())
}

pub(super) async fn read(pool: &PgPool, tenant: &Tenant, user: &str, id: &str, reverse: bool) -> Response {
    match read_result(pool, tenant, user, id, reverse).await {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(response) => response,
    }
}

async fn read_result(pool: &PgPool, tenant: &Tenant, user: &str, id: &str, reverse: bool) -> DbResult<serde_json::Value> {
    let allowed = readable_scopes(pool, tenant, user).await?;
    if readable_pages(pool, tenant, &[id.to_owned()], &allowed).await?.is_empty() {
        return Err(error(StatusCode::NOT_FOUND, "Knowledge page not found"));
    }
    let query = if reverse {
        "SELECT e.source_page_id,e.target_page_id,e.kind FROM scarlett_knowledge_evidence_links e JOIN scarlett_knowledge_pages p ON (p.org_id,p.project_id,p.instance_key,p.id)=(e.org_id,e.project_id,e.instance_key,e.source_page_id) WHERE e.org_id=$1 AND e.project_id=$2 AND e.instance_key=$3 AND e.target_page_id=$4 AND e.kind='depends_on' AND p.scope_id=ANY($5) AND p.deleted_at IS NULL AND p.merged_into IS NULL ORDER BY e.source_page_id LIMIT 101"
    } else {
        "SELECT e.source_page_id,e.target_page_id,e.kind FROM scarlett_knowledge_evidence_links e JOIN scarlett_knowledge_pages p ON (p.org_id,p.project_id,p.instance_key,p.id)=(e.org_id,e.project_id,e.instance_key,e.target_page_id) WHERE e.org_id=$1 AND e.project_id=$2 AND e.instance_key=$3 AND e.source_page_id=$4 AND p.scope_id=ANY($5) AND p.deleted_at IS NULL AND p.merged_into IS NULL ORDER BY e.target_page_id,e.kind LIMIT 101"
    };
    let rows = sqlx::query(query).bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(id).bind(&allowed)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading evidence links", cause))?;
    let links = rows.iter().take(100).map(|row| Ok(json!({"sourcePageId":string(row,"source_page_id")?,"targetPageId":string(row,"target_page_id")?,"kind":string(row,"kind")?}))).collect::<DbResult<Vec<_>>>()?;
    Ok(json!({"links":links,"truncated":rows.len()>100}))
}
