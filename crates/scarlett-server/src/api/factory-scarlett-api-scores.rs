use axum::{
    Extension,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::factory_hono_query;
use super::factory_request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};
use super::factory_scarlett_api_agents;
use super::factory_scarlett_api_stored_agents::get_resolved_in;
use super::factory_scarlett_api_workflows::workflow_is_registered;
use super::observability_scope::{self, ObservabilityScope};
use super::parity::mastra::stored_scope::StoredScope;
use super::{Original, ProjectReads, hono_decode_component, native_json};

#[path = "factory-scarlett-api-scores-save.rs"]
mod score_save;
const SCORERS: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/factory-scarlett-api-scores-registry.json"
));
const DEFAULT_PAGE: i64 = 0;
const DEFAULT_PER_PAGE: i64 = 10;
const MAX_PER_PAGE: i64 = 100;
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

const ENTITY_TYPES: &[&str] = &[
    "AGENT",
    "WORKFLOW",
    "TRAJECTORY",
    "STEP",
    "SCORER",
    "PROCESSOR",
    "EXTERNAL",
    "CUSTOM",
    "agent_run",
    "scorer_run",
    "classifier_evaluation",
    "scorer_step",
    "generic",
    "model_generation",
    "model_step",
    "model_inference",
    "model_chunk",
    "mcp_tool_call",
    "mcp_server_request",
    "processor_run",
    "tool_call",
    "client_tool_call",
    "provider_tool_call",
    "workflow_run",
    "workflow_step",
    "workflow_conditional",
    "workflow_conditional_eval",
    "workflow_parallel",
    "workflow_loop",
    "workflow_sleep",
    "workflow_wait_event",
    "memory_operation",
    "workspace_action",
    "rag_ingestion",
    "rag_embedding",
    "rag_vector_operation",
    "rag_action",
    "graph_action",
    "mapping",
    "skill_resolution",
    "skill_action",
];

const PROJ_COLS: &str = "\"id\" AS id,\"scorerId\" AS scorer_id,\"traceId\" AS trace_id,\"spanId\" AS span_id,\"runId\" AS run_id,scorer,\"preprocessStepResult\" AS preprocess_step_result,\"extractStepResult\" AS extract_step_result,\"analyzeStepResult\" AS analyze_step_result,score,reason,metadata,\"preprocessPrompt\" AS preprocess_prompt,\"extractPrompt\" AS extract_prompt,\"generateScorePrompt\" AS generate_score_prompt,\"generateReasonPrompt\" AS generate_reason_prompt,\"analyzePrompt\" AS analyze_prompt,\"reasonPrompt\" AS reason_prompt,input,output,\"additionalContext\" AS additional_context,\"requestContext\" AS request_context,\"entityType\" AS entity_type,entity,\"entityId\" AS entity_id,source,\"resourceId\" AS resource_id,\"threadId\" AS thread_id,\"organizationId\" AS organization_id,\"projectId\" AS project_id,\"batchId\" AS batch_id,\"datasetId\" AS dataset_id,\"datasetItemId\" AS dataset_item_id,\"createdAt\" AS created_at,\"createdAtZ\" AS created_at_z,\"updatedAt\" AS updated_at,\"updatedAtZ\" AS updated_at_z";

pub(super) fn scorer_is_registered(scorer_id: &str) -> bool {
    serde_json::from_str::<Value>(SCORERS).is_ok_and(|registry| registry.get(scorer_id).is_some())
}

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().map(str::to_owned);
    let method = request.method().clone();
    let headers = request.headers().clone();
    let scope = StoredScope::of(request.extensions()).cloned();
    if path == "/api/scores/scorers" {
        return registry(&headers, None);
    }
    if let Some(id) = path.strip_prefix("/api/scores/scorers/") {
        return registry(&headers, Some(&hono_decode_component(id)));
    }
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => return auth_failure(&headers, error),
    };
    let project = match observability_scope::resolve(&storage.pool, &request).await {
        Ok(scope) => scope,
        Err((status, error)) => return native_json(status, error, &headers),
    };
    if path == "/api/scores" {
        if method == Method::POST {
            return score_save::save(&storage.pool, &auth, &project, request).await;
        }
        return not_found();
    }
    if method != Method::GET {
        return not_found();
    }
    let pagination = parse_pagination(query.as_deref(), PagePolicy::Scores);
    if let Some(run_id) = path.strip_prefix("/api/scores/run/") {
        let run_id = hono_decode_component(run_id).into_owned();
        return list_scoped(
            &storage.pool,
            &auth,
            &project,
            &headers,
            pagination,
            query.as_deref(),
            Filter::Run(run_id),
        )
        .await;
    }
    if let Some(scorer_id) = path.strip_prefix("/api/scores/scorer/") {
        let scorer_id = hono_decode_component(scorer_id).into_owned();
        return list_scoped(
            &storage.pool,
            &auth,
            &project,
            &headers,
            pagination,
            query.as_deref(),
            Filter::Scorer(scorer_id),
        )
        .await;
    }
    if let Some(rest) = path.strip_prefix("/api/scores/entity/") {
        let Some((entity_type, entity_id)) = rest.split_once('/') else {
            return not_found();
        };
        if entity_id.contains('/') {
            return not_found();
        }
        let entity_type = hono_decode_component(entity_type).into_owned();
        let entity_id = hono_decode_component(entity_id).into_owned();
        if entity_type.is_empty() || entity_id.is_empty() {
            return not_found();
        }
        return list_entity(
            &storage.pool,
            scope.as_ref(),
            &auth,
            &project,
            &headers,
            pagination,
            query.as_deref(),
            &entity_type,
            &entity_id,
        )
        .await;
    }
    not_found()
}

fn auth_failure(headers: &HeaderMap, error: RequestAuthError) -> Response {
    let (status, message) = match error {
        RequestAuthError::AuthRequired => (StatusCode::UNAUTHORIZED, "unauthorized"),
        RequestAuthError::OrgRequired => (StatusCode::FORBIDDEN, "organization_required"),
    };
    native_json(status, json!({"error": message}), headers)
}

fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
}

fn registry(headers: &HeaderMap, scorer_id: Option<&str>) -> Response {
    let registry: Value = match serde_json::from_str(SCORERS) {
        Ok(value) => value,
        Err(error) => {
            tracing::error!("Invalid embedded scorer registry: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            );
        }
    };
    let body = match scorer_id {
        Some(id) => registry.get(id).cloned().unwrap_or(Value::Null),
        None => registry,
    };
    native_json(StatusCode::OK, body, headers)
}

struct ScoreRow {
    id: String,
    scorer_id: String,
    trace_id: Option<String>,
    span_id: Option<String>,
    run_id: String,
    scorer: Value,
    preprocess_step_result: Option<Value>,
    extract_step_result: Option<Value>,
    analyze_step_result: Option<Value>,
    score: f64,
    reason: Option<String>,
    metadata: Option<Value>,
    preprocess_prompt: Option<String>,
    extract_prompt: Option<String>,
    generate_score_prompt: Option<String>,
    generate_reason_prompt: Option<String>,
    analyze_prompt: Option<String>,
    reason_prompt: Option<String>,
    input: Value,
    output: Value,
    additional_context: Option<Value>,
    request_context: Option<Value>,
    entity_type: Option<String>,
    entity: Option<Value>,
    entity_id: String,
    source: String,
    resource_id: Option<String>,
    thread_id: Option<String>,
    project_id: Option<String>,
    batch_id: Option<String>,
    dataset_id: Option<String>,
    dataset_item_id: Option<String>,
    created_at: NaiveDateTime,
    created_at_z: Option<DateTime<Utc>>,
    updated_at: NaiveDateTime,
    updated_at_z: Option<DateTime<Utc>>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for ScoreRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            scorer_id: row.try_get("scorer_id")?,
            trace_id: row.try_get("trace_id")?,
            span_id: row.try_get("span_id")?,
            run_id: row.try_get("run_id")?,
            scorer: row.try_get("scorer")?,
            preprocess_step_result: row.try_get("preprocess_step_result")?,
            extract_step_result: row.try_get("extract_step_result")?,
            analyze_step_result: row.try_get("analyze_step_result")?,
            score: row.try_get("score")?,
            reason: row.try_get("reason")?,
            metadata: row.try_get("metadata")?,
            preprocess_prompt: row.try_get("preprocess_prompt")?,
            extract_prompt: row.try_get("extract_prompt")?,
            generate_score_prompt: row.try_get("generate_score_prompt")?,
            generate_reason_prompt: row.try_get("generate_reason_prompt")?,
            analyze_prompt: row.try_get("analyze_prompt")?,
            reason_prompt: row.try_get("reason_prompt")?,
            input: row.try_get("input")?,
            output: row.try_get("output")?,
            additional_context: row.try_get("additional_context")?,
            request_context: row.try_get("request_context")?,
            entity_type: row.try_get("entity_type")?,
            entity: row.try_get("entity")?,
            entity_id: row.try_get("entity_id")?,
            source: row.try_get("source")?,
            resource_id: row.try_get("resource_id")?,
            thread_id: row.try_get("thread_id")?,
            project_id: row.try_get("project_id")?,
            batch_id: row.try_get("batch_id")?,
            dataset_id: row.try_get("dataset_id")?,
            dataset_item_id: row.try_get("dataset_item_id")?,
            created_at: row.try_get("created_at")?,
            created_at_z: row.try_get("created_at_z")?,
            updated_at: row.try_get("updated_at")?,
            updated_at_z: row.try_get("updated_at_z")?,
        })
    }
}

fn format_ts(z: Option<DateTime<Utc>>, naive: NaiveDateTime) -> String {
    let dt = z.unwrap_or_else(|| DateTime::from_naive_utc_and_offset(naive, Utc));
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn project_row(row: &ScoreRow, trusted_org: &str) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("id".into(), json!(row.id.clone()));
    map.insert("scorerId".into(), json!(row.scorer_id.clone()));
    if let Some(value) = &row.trace_id {
        map.insert("traceId".into(), json!(value));
    }
    if let Some(value) = &row.span_id {
        map.insert("spanId".into(), json!(value));
    }
    map.insert("runId".into(), json!(row.run_id.clone()));
    map.insert("scorer".into(), row.scorer.clone());
    if let Some(value) = &row.preprocess_step_result {
        map.insert("preprocessStepResult".into(), value.clone());
    }
    if let Some(value) = &row.extract_step_result {
        map.insert("extractStepResult".into(), value.clone());
    }
    if let Some(value) = &row.analyze_step_result {
        map.insert("analyzeStepResult".into(), value.clone());
    }
    map.insert("score".into(), json!(row.score));
    if let Some(value) = &row.reason {
        map.insert("reason".into(), json!(value));
    }
    if let Some(value) = &row.metadata {
        map.insert("metadata".into(), value.clone());
    }
    if let Some(value) = &row.preprocess_prompt {
        map.insert("preprocessPrompt".into(), json!(value));
    }
    if let Some(value) = &row.extract_prompt {
        map.insert("extractPrompt".into(), json!(value));
    }
    if let Some(value) = &row.generate_score_prompt {
        map.insert("generateScorePrompt".into(), json!(value));
    }
    if let Some(value) = &row.generate_reason_prompt {
        map.insert("generateReasonPrompt".into(), json!(value));
    }
    if let Some(value) = &row.analyze_prompt {
        map.insert("analyzePrompt".into(), json!(value));
    }
    if let Some(value) = &row.reason_prompt {
        map.insert("reasonPrompt".into(), json!(value));
    }
    map.insert("input".into(), row.input.clone());
    map.insert("output".into(), row.output.clone());
    if let Some(value) = &row.additional_context {
        map.insert("additionalContext".into(), value.clone());
    }
    if let Some(value) = &row.request_context {
        map.insert("requestContext".into(), value.clone());
    }
    if let Some(value) = &row.entity_type {
        map.insert("entityType".into(), json!(value));
    }
    if let Some(value) = &row.entity {
        map.insert("entity".into(), value.clone());
    }
    map.insert("entityId".into(), json!(row.entity_id.clone()));
    map.insert("source".into(), json!(row.source.clone()));
    if let Some(value) = &row.resource_id {
        map.insert("resourceId".into(), json!(value));
    }
    if let Some(value) = &row.thread_id {
        map.insert("threadId".into(), json!(value));
    }
    map.insert("organizationId".into(), json!(trusted_org));
    if let Some(value) = &row.project_id {
        map.insert("projectId".into(), json!(value));
    }
    if let Some(value) = &row.batch_id {
        map.insert("batchId".into(), json!(value));
    }
    if let Some(value) = &row.dataset_id {
        map.insert("datasetId".into(), json!(value));
    }
    if let Some(value) = &row.dataset_item_id {
        map.insert("datasetItemId".into(), json!(value));
    }
    map.insert(
        "createdAt".into(),
        json!(format_ts(row.created_at_z, row.created_at)),
    );
    map.insert(
        "updatedAt".into(),
        json!(format_ts(row.updated_at_z, row.updated_at)),
    );
    map
}

fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal server error"}),
        headers,
    )
}

fn query_filter(query: Option<&str>, name: &str) -> Option<String> {
    factory_hono_query::pairs(query)
        .into_iter()
        .find(|(key, _)| key == name)
        .and_then(|(_, value)| (!value.is_empty()).then(|| value.into_owned()))
}

fn apply_trace_overlay(row: &ScoreRow, projected: &mut Map<String, Value>) {
    let Some(trace_id) = row.trace_id.as_deref() else {
        return;
    };
    let mut segments = trace_id.split('-');
    let head = segments.next().unwrap_or_default();
    let tail = segments.next().unwrap_or_default();
    if !head.is_empty() {
        projected.insert("traceId".into(), json!(head));
    }
    if !tail.is_empty() {
        projected.insert("spanId".into(), json!(tail));
    }
}
pub(super) async fn list_span(
    pool: &PgPool,
    request: Request,
    trace: &str,
    span: &str,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => return auth_failure(request.headers(), error),
    };
    let project = match observability_scope::resolve(pool, &request).await {
        Ok(scope) => scope,
        Err((status, error)) => return native_json(status, error, request.headers()),
    };
    list_scoped(
        pool,
        &auth,
        &project,
        request.headers(),
        parse_pagination(request.uri().query(), PagePolicy::Observability),
        None,
        Filter::Span {
            trace_id: hono_decode_component(trace).into_owned(),
            span_id: hono_decode_component(span).into_owned(),
        },
    )
    .await
}

pub(super) async fn list_trace(pool: &PgPool, request: Request, trace: &str) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => return auth_failure(request.headers(), error),
    };
    let project = match observability_scope::resolve(pool, &request).await {
        Ok(scope) => scope,
        Err((status, error)) => return native_json(status, error, request.headers()),
    };
    list_scoped(
        pool,
        &auth,
        &project,
        request.headers(),
        parse_pagination(request.uri().query(), PagePolicy::Observability),
        None,
        Filter::Trace(hono_decode_component(trace).into_owned()),
    )
    .await
}

pub(super) async fn get_trace_score(
    pool: &PgPool,
    request: Request,
    trace: &str,
    score_id: &str,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => return auth_failure(request.headers(), error),
    };
    let project = match observability_scope::resolve(pool, &request).await {
        Ok(scope) => scope,
        Err((status, error)) => return native_json(status, error, request.headers()),
    };
    let headers = request.headers().clone();
    let trace_id = hono_decode_component(trace).into_owned();
    let score_id = hono_decode_component(score_id).into_owned();
    let project_id = project.project_id().to_string();
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return internal_error(&headers),
    };
    let sql = format!(
        "SELECT {PROJ_COLS} FROM public.scarlett_scorers WHERE \"userId\" IS NOT DISTINCT FROM $1 AND \"organizationId\" IS NOT DISTINCT FROM $2 AND \"id\" = $3 AND \"traceId\" = $4 AND \"projectId\" IS NOT DISTINCT FROM $5",
        PROJ_COLS = PROJ_COLS
    );
    let row = sqlx::query_as::<_, ScoreRow>(&sql)
        .bind(&auth.user_id)
        .bind(&auth.org_id)
        .bind(&score_id)
        .bind(&trace_id)
        .bind(&project_id)
        .fetch_optional(&mut *tx)
        .await;
    let row = match row {
        Ok(row) => row,
        Err(_) => return internal_error(&headers),
    };
    let _ = tx.rollback().await;
    let score = row
        .map(|row| Value::Object(project_row(&row, &auth.org_id)))
        .unwrap_or(Value::Null);
    native_json(StatusCode::OK, json!({"score": score}), &headers)
}

enum Filter {
    Span {
        trace_id: String,
        span_id: String,
    },
    Run(String),
    Scorer(String),
    Entity {
        entity_type: String,
        entity_id: String,
    },
    Trace(String),
}

async fn list_scoped(
    pool: &PgPool,
    auth: &RequestAuth,
    project: &ObservabilityScope,
    headers: &HeaderMap,
    pagination: Result<(i64, i64), Vec<Value>>,
    query: Option<&str>,
    filter: Filter,
) -> Response {
    let (page, per_page) = match pagination {
        Ok(pagination) => pagination,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":issues}),
                headers,
            );
        }
    };
    let offset = page.saturating_mul(per_page);
    let project_id = project.project_id().to_string();
    let mut where_parts: Vec<String> = vec![
        "\"userId\" IS NOT DISTINCT FROM $1".to_string(),
        "\"organizationId\" IS NOT DISTINCT FROM $2".to_string(),
        "\"projectId\" IS NOT DISTINCT FROM $3".to_string(),
    ];
    let mut bound_filters: Vec<String> = vec![project_id];
    let mut param = 4;
    let by_span = matches!(filter, Filter::Span { .. });
    let by_trace = matches!(filter, Filter::Trace(_));
    let by_scorer = matches!(filter, Filter::Scorer(_));
    match filter {
        Filter::Span { trace_id, span_id } => {
            where_parts.push(format!(
                "\"traceId\" = ${param} AND \"spanId\" = ${}",
                param + 1
            ));
            bound_filters.extend([trace_id, span_id]);
            param += 2;
        }
        Filter::Run(value) => {
            where_parts.push(format!("\"runId\" = ${param}"));
            bound_filters.push(value);
            param += 1;
        }
        Filter::Scorer(value) => {
            where_parts.push(format!("\"scorerId\" = ${param}"));
            bound_filters.push(value);
            param += 1;
        }
        Filter::Entity {
            entity_type,
            entity_id,
        } => {
            where_parts.push(format!("\"entityId\" = ${param}"));
            bound_filters.push(entity_id);
            param += 1;
            where_parts.push(format!("\"entityType\" = ${param}"));
            bound_filters.push(entity_type);
            param += 1;
        }
        Filter::Trace(trace_id) => {
            where_parts.push(format!("\"traceId\" = ${param}"));
            bound_filters.push(trace_id);
            param += 1;
        }
    }
    if by_scorer {
        if let Some(value) = query_filter(query, "entityId") {
            where_parts.push(format!("\"entityId\" = ${param}"));
            bound_filters.push(value);
            param += 1;
        }
        if let Some(value) = query_filter(query, "entityType") {
            where_parts.push(format!("\"entityType\" = ${param}"));
            bound_filters.push(value);
            param += 1;
        }
    }
    let where_sql = where_parts.join(" AND ");
    let limit_idx = param;
    let offset_idx = param + 1;
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return internal_error(headers),
    };
    if sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return internal_error(headers);
    }
    let count_sql =
        format!("SELECT COUNT(*) AS total FROM public.scarlett_scorers WHERE {where_sql}");
    let mut count_query = sqlx::query_scalar::<_, i64>(&count_sql);
    count_query = count_query.bind(&auth.user_id).bind(&auth.org_id);
    for value in &bound_filters {
        count_query = count_query.bind(value);
    }
    let total: i64 = match count_query.fetch_one(&mut *transaction).await {
        Ok(total) => total,
        Err(_) => return internal_error(headers),
    };
    if total == 0 {
        return native_json(
            StatusCode::OK,
            json!({"pagination":{"total":0,"page":page,"perPage":per_page,"hasMore":false},"scores":[]}),
            headers,
        );
    }
    let page_sql = format!(
        "SELECT {cols} FROM public.scarlett_scorers WHERE {where_sql} ORDER BY \"createdAt\" DESC, \"id\" ASC LIMIT ${limit_idx} OFFSET ${offset_idx}",
        cols = PROJ_COLS,
        where_sql = where_sql,
        limit_idx = limit_idx,
        offset_idx = offset_idx
    );
    let mut page_query = sqlx::query_as::<_, ScoreRow>(&page_sql);
    page_query = page_query.bind(&auth.user_id).bind(&auth.org_id);
    for value in &bound_filters {
        page_query = page_query.bind(value);
    }
    let rows: Vec<ScoreRow> = match page_query
        .bind(per_page)
        .bind(offset)
        .fetch_all(&mut *transaction)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return internal_error(headers),
    };
    let scores: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut projected = project_row(row, &auth.org_id);
            if !by_span && !by_trace {
                apply_trace_overlay(row, &mut projected);
            }
            Value::Object(projected)
        })
        .collect();
    let has_more = offset.saturating_add(per_page) < total;
    if let Err(error) = transaction.rollback().await {
        tracing::error!("Native score read transaction cleanup failed: {error}");
        return internal_error(headers);
    }
    native_json(
        StatusCode::OK,
        json!({"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":has_more},"scores":scores}),
        headers,
    )
}

async fn list_entity(
    pool: &PgPool,
    scope: Option<&StoredScope>,
    auth: &RequestAuth,
    project: &ObservabilityScope,
    headers: &HeaderMap,
    pagination: Result<(i64, i64), Vec<Value>>,
    query: Option<&str>,
    entity_type: &str,
    entity_id: &str,
) -> Response {
    if let Err(issues) = &pagination {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":issues}),
            headers,
        );
    }
    if !ENTITY_TYPES.contains(&entity_type) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid query parameters",
                "issues": [{
                    "field": "entityType",
                    "message": format!("Invalid option: expected one of {}", ENTITY_TYPES.join("|"))
                }]
            }),
            headers,
        );
    }
    match entity_error(pool, scope, entity_type, entity_id).await {
        Ok(None) => {}
        Ok(Some((status, message))) => {
            return native_json(status, json!({"error": message}), headers);
        }
        Err(error) => {
            tracing::error!("Native score entity lookup error: {error}");
            return internal_error(headers);
        }
    }
    list_scoped(
        pool,
        auth,
        project,
        headers,
        pagination,
        query,
        Filter::Entity {
            entity_type: entity_type.to_string(),
            entity_id: entity_id.to_string(),
        },
    )
    .await
}

async fn entity_error(
    pool: &PgPool,
    scope: Option<&StoredScope>,
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<(StatusCode, String)>, String> {
    match entity_type {
        "AGENT" => {
            if code_agent_exists(entity_id) {
                return Ok(None);
            }
            match get_resolved_in(pool, scope, entity_id, "published")
                .await
                .map_err(|error| error.to_string())?
            {
                Some(agent)
                    if agent.get("resolvedVersionId").is_some() && local_user_can_read(&agent) =>
                {
                    Ok(None)
                }
                _ => Ok(Some((
                    StatusCode::NOT_FOUND,
                    format!("Agent with id {entity_id} not found"),
                ))),
            }
        }
        "WORKFLOW" => {
            if workflow_is_registered(entity_id) {
                return Ok(None);
            }
            let stored: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_definitions WHERE id=$1 AND status='active')",
            )
            .bind(entity_id)
            .fetch_one(pool)
            .await
            .map_err(|error| error.to_string())?;
            if stored {
                Ok(None)
            } else {
                Ok(Some((
                    StatusCode::NOT_FOUND,
                    format!("Workflow with id {entity_id} not found"),
                )))
            }
        }
        _ => Ok(None),
    }
}

fn local_user_can_read(agent: &Value) -> bool {
    let owned_by_local = agent
        .get("authorId")
        .is_none_or(|owner| owner.is_null() || owner.as_str() == Some("local"));
    owned_by_local || agent.get("visibility").and_then(Value::as_str) == Some("public")
}

fn code_agent_exists(agent_id: &str) -> bool {
    let registry = factory_scarlett_api_agents::registry();
    ["agentDetails", "agents"].into_iter().any(|view| {
        registry
            .get(view)
            .and_then(Value::as_object)
            .is_some_and(|agents| agents.contains_key(agent_id))
    })
}

fn coerce_query_number(value: &str, minimum: i64) -> Result<i64, &'static str> {
    let trimmed =
        value.trim_matches(|ch: char| ch != '\u{85}' && ch.is_whitespace() || ch == '\u{feff}');
    let number = if trimmed.is_empty() {
        0.0
    } else {
        js_number(trimmed).ok_or("Invalid input: expected number, received NaN")?
    };
    if !number.is_finite() {
        return Err("Invalid input: expected number, received NaN");
    }
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received number");
    }
    if number < minimum as f64 {
        return Err(if minimum == 1 {
            "Too small: expected number to be >=1"
        } else {
            "Too small: expected number to be >=0"
        });
    }
    if number > MAX_SAFE {
        return Err("Too big: expected number to be <=9007199254740991");
    }
    Ok(number as i64)
}

fn js_number(text: &str) -> Option<f64> {
    if let Some((digits, radix)) = [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ]
    .into_iter()
    .find_map(|(prefix, radix)| text.strip_prefix(prefix).map(|digits| (digits, radix)))
    {
        if digits.is_empty() {
            return None;
        }
        return digits.chars().try_fold(0.0, |value, digit| {
            digit
                .to_digit(radix)
                .map(|digit| value * f64::from(radix) + f64::from(digit))
        });
    }
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'e' | b'E' | b'.' | b'+' | b'-'))
    {
        return None;
    }
    text.parse().ok()
}

enum PagePolicy {
    Scores,
    Observability,
}

fn parse_pagination(query: Option<&str>, policy: PagePolicy) -> Result<(i64, i64), Vec<Value>> {
    let mut issues: Vec<Value> = Vec::new();
    let mut page_value = None;
    let mut per_page_value = None;
    let mut page_multi = false;
    let mut per_page_multi = false;
    for (name, value) in factory_hono_query::pairs(query) {
        match name.as_ref() {
            "page" => page_multi |= page_value.replace(value).is_some(),
            "perPage" => per_page_multi |= per_page_value.replace(value).is_some(),
            _ => {}
        }
    }
    let page = if page_multi {
        issues
            .push(json!({"field":"page","message":"Invalid input: expected number, received NaN"}));
        DEFAULT_PAGE
    } else {
        match page_value.as_deref() {
            None => DEFAULT_PAGE,
            Some(value) => match coerce_query_number(value, 0) {
                Ok(number) => number,
                Err(message) => {
                    issues.push(json!({"field":"page","message":message}));
                    DEFAULT_PAGE
                }
            },
        }
    };
    let per_page = if per_page_multi {
        issues.push(
            json!({"field":"perPage","message":"Invalid input: expected number, received NaN"}),
        );
        DEFAULT_PER_PAGE
    } else {
        match per_page_value.as_deref() {
            None => DEFAULT_PER_PAGE,
            Some(value) => {
                let parsed = match policy {
                    PagePolicy::Scores => {
                        coerce_query_number(value, 0).map(|n| n.min(MAX_PER_PAGE))
                    }
                    PagePolicy::Observability => match coerce_query_number(value, 1) {
                        Ok(n) if n > MAX_PER_PAGE => Err("Too big: expected number to be <=100"),
                        result => result,
                    },
                };
                match parsed {
                    Ok(number) => number,
                    Err(message) => {
                        issues.push(json!({"field":"perPage","message":message}));
                        DEFAULT_PER_PAGE
                    }
                }
            }
        }
    };
    if issues.is_empty() {
        Ok((page, per_page))
    } else {
        Err(issues)
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-scores-tests.rs"]
mod tests;
