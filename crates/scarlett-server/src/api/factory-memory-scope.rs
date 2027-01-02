use std::{future::Future, pin::Pin, sync::Arc};

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::pg::memory_api::MemoryScope;
use serde_json::json;
use sqlx::PgPool;

use super::native_json;

/// Memory rows are scoped by the authenticated org and the explicitly selected
/// project. Keeping this lookup in one function lets the F2 credential-aware
/// `ProjectScope::from_headers` replace it without changing memory handlers.
pub(super) struct LoopbackMemoryPrincipal {
    pool: PgPool,
    org_id: String,
}

impl LoopbackMemoryPrincipal {
    pub(super) fn new(pool: PgPool, org_id: String) -> Arc<dyn MemoryPrincipal> {
        Arc::new(Self { pool, org_id })
    }
}

impl MemoryPrincipal for LoopbackMemoryPrincipal {
    fn resolve<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<MemoryScope, Response>> + Send + 'a>> {
        Box::pin(async move { resolve_project_scope(&self.pool, &self.org_id, headers).await })
    }
}

/// Installed on the live memory router. Test-only fixed principals keep working
/// through the extension override in `resolve`.
pub(crate) fn production_principal(pool: PgPool, org_id: String) -> Arc<dyn MemoryPrincipal> {
    LoopbackMemoryPrincipal::new(pool, org_id)
}

async fn resolve_project_scope(
    pool: &PgPool,
    org_id: &str,
    headers: &HeaderMap,
) -> Result<MemoryScope, Response> {
    let mut values = headers.get_all("x-scarlett-project").iter();
    let Some(value) = values.next() else {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
            headers,
        ));
    };
    if values.next().is_some() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
            headers,
        ));
    }
    let project_id = std::str::from_utf8(value.as_bytes())
        .ok()
        .and_then(|value| uuid::Uuid::parse_str(value.trim()).ok())
        .ok_or_else(|| project_not_found(headers))?;
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id=$1 AND id=$2)",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(|_| {
        native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Memory project scope is unavailable","retryable":true}),
            headers,
        )
    })?;
    if !exists {
        return Err(project_not_found(headers));
    }
    Ok(MemoryScope {
        org_id: org_id.to_owned(),
        project_id,
    })
}

fn project_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found.","code":"project_not_found"}),
        headers,
    )
}

pub trait MemoryPrincipal: Send + Sync + 'static {
    fn resolve<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<MemoryScope, Response>> + Send + 'a>>;
}

#[cfg(test)]
impl MemoryPrincipal for MemoryScope {
    fn resolve<'a>(
        &'a self,
        _headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<MemoryScope, Response>> + Send + 'a>> {
        Box::pin(std::future::ready(Ok(self.clone())))
    }
}

#[cfg(test)]
pub(super) fn trusted_scope(org_id: &str, project_id: &str) -> Arc<dyn MemoryPrincipal> {
    let scope = MemoryScope {
        org_id: org_id.to_owned(),
        project_id: uuid::Uuid::parse_str(project_id).expect("valid test project id"),
    };
    Arc::new(scope)
}
pub(super) async fn resolve(
    resolver: Option<&Arc<dyn MemoryPrincipal>>,
    headers: &HeaderMap,
) -> Result<MemoryScope, Response> {
    let Some(resolver) = resolver else {
        return Err(native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Memory project scope is unavailable","retryable":true}),
            headers,
        ));
    };
    resolver.resolve(headers).await
}
