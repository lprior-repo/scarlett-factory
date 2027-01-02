use super::common::{DbResult, Page, Tenant, error, internal, page, string};
use axum::http::StatusCode;
use scarlett_runtime::knowledge_access::{CompiledScopes, KnowledgeRole, ParentAddress, encode_scope_value};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;

pub(super) async fn readable_scopes(pool: &PgPool, tenant: &Tenant, user: &str) -> DbResult<Vec<String>> {
    scopes_with_role(pool, tenant, user, KnowledgeRole::Viewer).await
}

pub(super) async fn writable_scopes(pool: &PgPool, tenant: &Tenant, user: &str) -> DbResult<Vec<String>> {
    scopes_with_role(pool, tenant, user, KnowledgeRole::Editor).await
}

async fn scopes_with_role(pool: &PgPool, tenant: &Tenant, user: &str, minimum: KnowledgeRole) -> DbResult<Vec<String>> {
    let rows = sqlx::query("SELECT declaration_key,config FROM scarlett_knowledge_scope_declarations WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 ORDER BY declaration_key LIMIT 1001")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge access", cause))?;
    if rows.len() > 1000 {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "Knowledge access limit exceeded"));
    }
    let mut declarations = Map::new();
    for row in &rows {
        declarations.insert(string(row, "declaration_key")?, super::common::json_column(row, "config")?);
    }
    let scopes = CompiledScopes::compile(&Value::Object(declarations))
        .map_err(|_| error(StatusCode::SERVICE_UNAVAILABLE, "Invalid Knowledge access configuration"))?;
    let principals = vec![
        format!("resource:{}", encode_scope_value(user)),
        format!("org:{}", encode_scope_value(&tenant.org)),
    ];
    let rows = sqlx::query("SELECT id,address,parent_id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND is_scope AND deleted_at IS NULL AND merged_into IS NULL ORDER BY id LIMIT 10001")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_all(pool).await
        .map_err(|cause| internal("Error reading Knowledge access", cause))?;
    if rows.len() > 10000 {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "Knowledge access limit exceeded"));
    }
    let mut addresses = HashMap::new();
    for row in &rows {
        if let Some(address) = super::common::optional_string(row, "address")? {
            addresses.insert(string(row, "id")?, address);
        }
    }
    let mut allowed = Vec::new();
    for row in &rows {
        let Some(address) = super::common::optional_string(row, "address")? else { continue };
        let parent_id = super::common::optional_string(row, "parent_id")?;
        let parent = match parent_id.as_ref() {
            None => ParentAddress::None,
            Some(id) => match addresses.get(id) {
                Some(address) => ParentAddress::Address(address),
                None => ParentAddress::Unknown,
            },
        };
        if scopes.role_on(&principals, &address, parent).is_some_and(|role| role.at_least(minimum)) {
            allowed.push(string(row, "id")?);
        }
    }
    Ok(allowed)
}

pub(super) async fn readable_pages(pool: &PgPool, tenant: &Tenant, ids: &[String], allowed: &[String]) -> DbResult<HashMap<String, Page>> {
    if ids.is_empty() || allowed.is_empty() { return Ok(HashMap::new()); }
    let rows = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=ANY($4) AND scope_id=ANY($5) AND deleted_at IS NULL AND merged_into IS NULL")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).bind(ids).bind(allowed)
        .fetch_all(pool).await.map_err(|cause| internal("Error reading Knowledge graph", cause))?;
    let mut pages = HashMap::new();
    for row in &rows {
        let page = page(row)?;
        pages.insert(page.id.clone(), page);
    }
    Ok(pages)
}
