use axum::{Extension, extract::Request, http::{Method, StatusCode}, response::Response};
use sqlx::PgPool;
use crate::units::ProjectReads;
use common::{Params, Tenant, error, instance_exists, list_instances, query_params};
use events::events;
use graph_access::readable_scopes;
use item_links::item_links;
use queries::{activity, search, sequence};
use reads::{graph, link_counts, page_links, page_view, resolve_page, tree};

#[path = "knowledge/common.rs"]
mod common;
#[path = "knowledge/events.rs"]
mod events;
#[path = "knowledge/evidence.rs"]
mod evidence;
#[path = "knowledge/findings.rs"]
mod findings;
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

fn decode_reference(value: &str) -> Option<String> {
    let reference = decode_path(value)?;
    (!reference.is_empty() && reference.chars().count() <= 2048).then_some(reference)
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
        key,
    };
    if matches!(segments.as_slice(), [_, "findings"]) {
        return findings::handle(&storage.pool, &tenant, principal.user_id(), request, &params).await;
    }
    match instance_exists(&storage.pool, &tenant).await {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::NOT_FOUND, format!("Knowledge {} not found", tenant.key)),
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
        [_, "graph"] => graph(&storage.pool, &tenant, &params, principal.user_id()).await,
        [_, "search"] => search(&storage.pool, &tenant, &params).await,
        [_, "events"] => events(&storage.pool, tenant, &params).await,
        [_, "tree" | "link-counts" | "activity"]
        | [_, "pages", _]
        | [_, "pages", _, "links" | "sequence" | "item-links"] => {
            read_scoped(&storage.pool, &tenant, &params, &segments, principal.user_id()).await
        }
        _ => error(StatusCode::NOT_FOUND, "Knowledge endpoint not found"),
    }
}

async fn read_scoped(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
    segments: &[&str],
    user: &str,
) -> Response {
    let reference = match segments.get(2) {
        Some(raw) => match decode_reference(raw) {
            Some(reference) => Some(reference),
            None => return error(StatusCode::BAD_REQUEST, "Invalid page reference"),
        },
        None => None,
    };
    let allowed = match readable_scopes(pool, tenant, user).await {
        Ok(allowed) => allowed,
        Err(response) => return response,
    };
    match (segments, reference.as_deref()) {
        ([_, "tree"], _) => tree(pool, tenant, params, &allowed).await,
        ([_, "link-counts"], _) => link_counts(pool, tenant, params, &allowed).await,
        ([_, "activity"], _) => activity(pool, tenant, params, &allowed).await,
        ([_, "pages", _], Some(reference)) => page_view(pool, tenant, reference, params, &allowed).await,
        ([_, "pages", _, route], Some(reference)) => {
            read_page_child(pool, tenant, params, reference, route, &allowed).await
        }
        _ => error(StatusCode::NOT_FOUND, "Knowledge endpoint not found"),
    }
}

async fn read_page_child(
    pool: &PgPool,
    tenant: &Tenant,
    params: &Params,
    reference: &str,
    route: &str,
    allowed: &[String],
) -> Response {
    let page = match resolve_page(pool, tenant, reference, allowed).await {
        Ok(Some(page)) => page,
        Ok(None) => return error(StatusCode::NOT_FOUND, if route == "links" {
            "Knowledge page not found"
        } else {
            "Knowledge sequence not found"
        }),
        Err(response) => return response,
    };
    match route {
        "links" => page_links(pool, tenant, &page.id, params, allowed).await,
        "sequence" => sequence(pool, tenant, &page.id, params, allowed).await,
        "item-links" => item_links(pool, tenant, &page.id, params, allowed).await,
        _ => error(StatusCode::NOT_FOUND, "Knowledge endpoint not found"),
    }
}
