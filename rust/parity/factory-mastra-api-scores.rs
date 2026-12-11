//! Native read routes for Mastra's score and scorer APIs.
//!
//! Route semantics are pinned to the installed `@mastra/server` scores handler
//! and `@mastra/pg` ScoresPG implementation; the code-defined scorer registry
//! is embedded from `factory-mastra-api-scores-registry.json`.
//! Source evidence: `node_modules/@mastra/deployer/node_modules/@mastra/server/dist/scores-e2wpnbas.js:18-95,105-278`,
//! `node_modules/@mastra/pg/dist/index.js:25767-25786,25906-26124`, and
//! `node_modules/@mastra/core/dist/constants-CFWgIaqA.js:1353-1470`.
//! Factory auth and deployer CORS/timeout wrap these API routes
//! (`factory.js:1654-1660`; `server/index.js:5141-5150`).

use axum::{
    Extension,
    extract::Request,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, types::Json};

use super::{ProjectReads, native_json};

const SCORERS: &str = include_str!("factory-mastra-api-scores-registry.json");
const DEFAULT_PAGE: i64 = 0;
const DEFAULT_PER_PAGE: i64 = 10;
const MAX_PER_PAGE: i64 = 100;

/// getScorerById over the embedded scorer registry (resolveTarget, manager-BUIpgltB.js L58).
pub(super) fn scorer_is_registered(scorer_id: &str) -> bool {
    serde_json::from_str::<Value>(SCORERS).is_ok_and(|registry| registry.get(scorer_id).is_some())
}

#[derive(Clone, Copy)]
enum Filter<'a> {
    Run(&'a str),
    Scorer {
        scorer_id: &'a str,
        entity_id: Option<&'a str>,
        entity_type: Option<&'a str>,
    },
    Entity {
        entity_id: &'a str,
        entity_type: &'a str,
    },
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    if path == "/api/scores/scorers" {
        return registry(request.headers(), None);
    }
    if let Some(id) = path.strip_prefix("/api/scores/scorers/") {
        return registry(request.headers(), Some(id));
    }
    let filter = if let Some(run_id) = path.strip_prefix("/api/scores/run/") {
        Some(Filter::Run(run_id))
    } else if let Some(scorer_id) = path.strip_prefix("/api/scores/scorer/") {
        Some(Filter::Scorer {
            scorer_id,
            entity_id: query_value(request.uri().query(), "entityId"),
            entity_type: query_value(request.uri().query(), "entityType"),
        })
    } else {
        parse_entity_path(path)
    };
    let Some(filter) = filter else {
        return not_found();
    };
    let (page, per_page) = match pagination(request.uri().query()) {
        Ok(pagination) => pagination,
        Err((field, message)) => return invalid_query(request.headers(), field, message),
    };
    match list_scores(&storage.pool, filter, page, per_page).await {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(error) => {
            eprintln!("Native score storage error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                request.headers(),
            )
        }
    }
}

fn registry(headers: &axum::http::HeaderMap, scorer_id: Option<&str>) -> Response {
    let registry: Value = match serde_json::from_str(SCORERS) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("Invalid embedded scorer registry: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            );
        }
    };
    let body = match scorer_id {
        Some(id) => match registry.get(id) {
            Some(value) => value.clone(),
            None => Value::Null,
        },
        None => registry,
    };
    native_json(StatusCode::OK, body, headers)
}

fn parse_entity_path(path: &str) -> Option<Filter<'_>> {
    let suffix = path.strip_prefix("/api/scores/entity/")?;
    let (entity_type, entity_id) = suffix.split_once('/')?;
    (!entity_type.is_empty() && !entity_id.is_empty() && !entity_id.contains('/')).then_some(
        Filter::Entity {
            entity_type,
            entity_id,
        },
    )
}

fn query_value<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn pagination(query: Option<&str>) -> Result<(i64, i64), (&'static str, &'static str)> {
    let page = match query_value(query, "page") {
        Some(value) => parse_pagination_value(value).map_err(|message| ("page", message))?,
        None => DEFAULT_PAGE,
    };
    let per_page = match query_value(query, "perPage") {
        Some(value) => parse_pagination_value(value).map_err(|message| ("perPage", message))?,
        None => DEFAULT_PER_PAGE,
    };
    Ok((page, per_page.min(MAX_PER_PAGE)))
}

fn parse_pagination_value(value: &str) -> Result<i64, &'static str> {
    let number = if value.is_empty() {
        0.0
    } else {
        value
            .parse::<f64>()
            .map_err(|_| "Invalid input: expected number, received NaN")?
    };
    if !number.is_finite() {
        return Err("Invalid input: expected number, received NaN");
    }
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received number");
    }
    if number < 0.0 {
        return Err("Too small: expected number to be >=0");
    }
    if number > i64::MAX as f64 {
        return Err("Too big: expected number to be <=9007199254740991");
    }
    Ok(number as i64)
}

fn invalid_query(headers: &axum::http::HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

async fn list_scores(
    pool: &PgPool,
    filter: Filter<'_>,
    page: i64,
    per_page: i64,
) -> Result<Value, sqlx::Error> {
    let offset = page.saturating_mul(per_page);
    let mut count =
        QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM mastra_scorers AS s WHERE ");
    append_filter(&mut count, filter);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut rows = QueryBuilder::<Postgres>::new(
        "SELECT jsonb_strip_nulls((to_jsonb(s) - 'createdAtZ' - 'updatedAtZ' - 'createdAt' - 'updatedAt') || jsonb_build_object('createdAt', to_jsonb(s.\"createdAtZ\"), 'updatedAt', to_jsonb(s.\"updatedAtZ\"))) FROM mastra_scorers AS s WHERE ",
    );
    append_filter(&mut rows, filter);
    rows.push(" ORDER BY s.\"createdAt\" DESC LIMIT ")
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind(offset);
    let records: Vec<Json<Value>> = rows.build_query_scalar().fetch_all(pool).await?;
    let scores = records
        .into_iter()
        .map(|record| response_score(record.0))
        .collect::<Vec<_>>();
    Ok(
        json!({"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page) < total},"scores":scores}),
    )
}

fn append_filter<'a>(query: &mut QueryBuilder<'a, Postgres>, filter: Filter<'a>) {
    match filter {
        Filter::Run(run_id) => {
            query.push("s.\"runId\" = ").push_bind(run_id);
        }
        Filter::Scorer {
            scorer_id,
            entity_id,
            entity_type,
        } => {
            query.push("s.\"scorerId\" = ").push_bind(scorer_id);
            if let Some(entity_id) = entity_id.filter(|value| !value.is_empty()) {
                query.push(" AND s.\"entityId\" = ").push_bind(entity_id);
            }
            if let Some(entity_type) = entity_type.filter(|value| !value.is_empty()) {
                query
                    .push(" AND s.\"entityType\" = ")
                    .push_bind(entity_type);
            }
        }
        Filter::Entity {
            entity_id,
            entity_type,
        } => {
            query
                .push("s.\"entityId\" = ")
                .push_bind(entity_id)
                .push(" AND s.\"entityType\" = ")
                .push_bind(entity_type);
        }
    }
}
fn response_score(score: Value) -> Value {
    let mut score = add_trace_details(score);
    let Some(object) = score.as_object_mut() else {
        return score;
    };
    ["createdAt", "updatedAt"].into_iter().for_each(|field| {
        if let Some(timestamp) = object
            .get(field)
            .and_then(Value::as_str)
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        {
            object.insert(
                field.to_owned(),
                Value::String(
                    timestamp
                        .with_timezone(&Utc)
                        .to_rfc3339_opts(SecondsFormat::Millis, true),
                ),
            );
        }
    });
    score
}

fn add_trace_details(mut score: Value) -> Value {
    let Some(trace_id) = score
        .get("traceId")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return score;
    };
    let mut parts = trace_id.splitn(2, '-');
    let Some(trace) = parts.next() else {
        return score;
    };
    if let Some(object) = score.as_object_mut() {
        object.insert("traceId".to_owned(), Value::String(trace.to_owned()));
        if let Some(span) = parts.next() {
            object.insert("spanId".to_owned(), Value::String(span.to_owned()));
        }
    }
    score
}
fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
}
