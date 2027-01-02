use axum::{
    Extension,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use sqlx::{PgPool, Row};

use super::Original;
use crate::units::ProjectReads;
use common::{DbResult, Tenant, error, instance_exists, internal, list_instances, query_params};
use events::events;
use item_links::item_links;
use queries::{activity, search, sequence};
use reads::{graph, link_counts, page_links, page_view, resolve_page, tree};

#[path = "knowledge/common.rs"]
mod common;
#[path = "knowledge/events.rs"]
mod events;
#[path = "knowledge/evidence.rs"]
mod evidence;
#[path = "knowledge/graph_access.rs"]
mod graph_access;
#[path = "knowledge/item_links.rs"]
mod item_links;
#[path = "knowledge/queries.rs"]
mod queries;
#[path = "knowledge/reads.rs"]
mod reads;

fn decode_path(value: &str) -> Option<String> {
    crate::spa::percent_decode(value).map(|value| value.into_owned())
}

pub(crate) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let method = request.method().clone();
    if method != Method::GET && method != Method::POST {
        return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let path = request
        .uri()
        .path()
        .trim_start_matches("/api/knowledge")
        .trim_matches('/');
    let params = query_params(request.uri());
    let (principal, org, project) = match super::contract::authorize_request(&storage.pool, &request).await {
        Ok((principal, scope)) => (principal, scope.org_id().to_owned(), scope.project_id().to_string()),
        Err(cause) => return cause.encode_agent_api(),
    };
    if path.is_empty() {
        if method != Method::GET { return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed"); }
        return list_instances(&storage.pool, &org, &project, &params).await;
    }
    let segments = path.split('/').collect::<Vec<_>>();
    let Some(key) = segments.first().and_then(|value| decode_path(value)) else {
        return error(StatusCode::NOT_FOUND, "Knowledge endpoint not found");
    };
    if key.is_empty() || key.chars().count() > 512 {
        return error(StatusCode::BAD_REQUEST, "Invalid Knowledge key");
    }
    let tenant = Tenant {
        org,
        project,
        key: key.clone(),
    };
    match instance_exists(&storage.pool, &tenant).await {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::NOT_FOUND, format!("Knowledge {key} not found")),
        Err(response) => return response,
    }
    if method == Method::POST {
        if matches!(segments.as_slice(), [_, "evidence-links"]) {
            return evidence::write(&storage.pool, &tenant, principal.user_id(), request).await;
        }
        return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    if let Err(response) = common::limit(&params, "limit", 100) {
        return response;
    }
    match segments.as_slice() {
        [_, "pages", id, direction @ ("evidence" | "dependents")] => {
            let Some(id) = decode_path(id) else { return error(StatusCode::BAD_REQUEST, "Invalid page reference"); };
            evidence::read(&storage.pool, &tenant, principal.user_id(), &id, *direction == "dependents").await
        }
        [_, "tree"] => tree(&storage.pool, &tenant, &params).await,
        [_, "link-counts"] => link_counts(&storage.pool, &tenant, &params).await,
        [_, "graph"] => graph(&storage.pool, &tenant, &params, principal.user_id()).await,
        [_, "search"] => search(&storage.pool, &tenant, &params).await,
        [_, "activity"] => activity(&storage.pool, &tenant, &params).await,
        [_, "events"] => events(&storage.pool, tenant, &params).await,
        [_, "pages", reference] => {
            let Some(reference) = decode_path(reference) else {
                return error(StatusCode::BAD_REQUEST, "Invalid page reference");
            };
            if reference.is_empty() || reference.chars().count() > 2048 {
                return error(StatusCode::BAD_REQUEST, "Invalid page reference");
            }
            page_view(&storage.pool, &tenant, &reference, &params).await
        }
        [_, "pages", reference, "links"] => {
            let Some(reference) = decode_path(reference) else {
                return error(StatusCode::BAD_REQUEST, "Invalid page reference");
            };
            match resolve_page(&storage.pool, &tenant, &reference).await {
                Ok(Some(page)) => page_links(&storage.pool, &tenant, &page.id, &params).await,
                Ok(None) => error(StatusCode::NOT_FOUND, "Knowledge page not found"),
                Err(response) => response,
            }
        }
        [_, "pages", reference, "sequence"] => {
            let Some(reference) = decode_path(reference) else {
                return error(StatusCode::BAD_REQUEST, "Invalid page reference");
            };
            match resolve_page(&storage.pool, &tenant, &reference).await {
                Ok(Some(page)) => sequence(&storage.pool, &tenant, &page.id, &params).await,
                Ok(None) => error(StatusCode::NOT_FOUND, "Knowledge sequence not found"),
                Err(response) => response,
            }
        }
        [_, "pages", reference, "item-links"] => {
            let Some(reference) = decode_path(reference) else {
                return error(StatusCode::BAD_REQUEST, "Invalid page reference");
            };
            match resolve_page(&storage.pool, &tenant, &reference).await {
                Ok(Some(page)) => item_links(&storage.pool, &tenant, &page.id, &params).await,
                Ok(None) => error(StatusCode::NOT_FOUND, "Knowledge sequence not found"),
                Err(response) => response,
            }
        }
        _ => error(StatusCode::NOT_FOUND, "Knowledge endpoint not found"),
    }
}
