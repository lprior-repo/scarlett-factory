use axum::{Extension, extract::{Path, Request, rejection::PathRejection}, http::Method, response::Response};
use scarlett_runtime::pg::cost_routing::review;
use super::{authorize, body, database, invalid_query, map_routing_error, mutation_response, project_path};
use super::super::ProjectReads;

pub(in crate::units) async fn routing_review(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let result = async move {
        let project = project_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let before = match request.uri().query() {
            None => None,
            Some(query) if request.method() == Method::GET => Some(query.strip_prefix("before=")
                .and_then(|raw| raw.parse::<i64>().ok()).filter(|n| *n > 0).ok_or_else(invalid_query)?),
            Some(_) => return Err(invalid_query()),
        };
        let input = if request.method() == Method::POST {
            let (_, bytes, _) = body(request).await?;
            Some(serde_json::from_slice::<review::Review>(&bytes).map_err(|_| invalid_query())?)
        } else {
            None
        };
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let response = match input {
            Some(input) => review::decide(&mut tx, &scope.org, project, &scope.actor, input).await,
            None => review::snapshot(&mut tx, &scope.org, project, &scope.actor, before).await,
        }.map_err(map_routing_error)?;
        tx.commit().await.map_err(|_| database())?;
        Ok(response)
    }.await;
    mutation_response(result, &headers)
}
