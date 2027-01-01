use std::{future::Future, pin::Pin, sync::Arc};

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::pg::memory_api::MemoryScope;
use serde_json::json;

use super::native_json;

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
