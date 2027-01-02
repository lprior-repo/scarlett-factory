use axum::{
    Extension,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response, Sse, sse::Event},
};
use futures_util::{Stream, StreamExt};
use jiff::Timestamp;
use scarlett_runtime::knowledge::{
    HitKind, SearchRank, SequenceCursor, compare_positions, compare_search_hits,
    decode_sequence_cursor, encode_sequence_cursor, field_points, search_term_weights,
    search_words, sequence_item_search_text, sequence_type_filter, sequence_type_matches,
    valid_offset_cursor,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, postgres::PgRow};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    convert::Infallible,
    time::{Duration, Instant},
};
use url::form_urlencoded;

use super::Original;
use crate::units::ProjectReads;

include!("factory-scarlett-api-knowledge/common.rs");
include!("factory-scarlett-api-knowledge/reads.rs");
include!("factory-scarlett-api-knowledge/queries.rs");
include!("factory-scarlett-api-knowledge/item_links.rs");
include!("factory-scarlett-api-knowledge/events.rs");

fn decode_path(value: &str) -> Option<String> {
    crate::factory_spa::percent_decode(value).map(|value| value.into_owned())
}

async fn instance_exists(pool: &PgPool, tenant: &Tenant) -> DbResult<bool> {
    let row=sqlx::query("SELECT 1 FROM scarlett_knowledge_instances WHERE org_id=$1 AND project_id=$2 AND knowledge_key=$3")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_optional(pool).await
        .map_err(|cause|internal("Error resolving Knowledge instance",cause))?;
    Ok(row.is_some())
}

pub(crate) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let method = request.method().clone();
    if method != Method::GET {
        return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let path = request
        .uri()
        .path()
        .trim_start_matches("/api/knowledge")
        .trim_matches('/');
    let params = query_params(request.uri());
    let (org, project) = match super::parity::authorize_request(&storage.pool, &request).await {
        Ok((_principal, scope)) => (scope.org_id().to_owned(), scope.project_id().to_string()),
        Err(cause) => return cause.encode_mastra(),
    };
    if path.is_empty() {
        return list_instances(&storage.pool, &org, &project).await;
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
    match segments.as_slice() {
        [_] => error(StatusCode::NOT_FOUND, "Knowledge endpoint not found"),
        [_, "tree"] => tree(&storage.pool, &tenant, &params).await,
        [_, "link-counts"] => link_counts(&storage.pool, &tenant, &params).await,
        [_, "graph"] => graph(&storage.pool, &tenant, &params).await,
        [_, "search"] => search(&storage.pool, &tenant, &params).await,
        [_, "activity"] => activity(&storage.pool, &tenant, &params).await,
        [_, "events"] => events(&storage.pool, tenant).await,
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
