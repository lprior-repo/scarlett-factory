use super::super::factory_scarlett_api_agent_controller::om_read::{
    RECORD_COLUMNS, ReadError, project,
};
use super::{
    QueryPair, invalid_agent_id, invalid_query_field, native_json, storage_failure, value,
};
use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Utc};
use scarlett_runtime::pg::memory_api::MemoryScope;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::time::Duration;

type Query = [QueryPair];

struct Scope<'a> {
    resource: &'a str,
    thread: Option<&'a str>,
    memory: &'a MemoryScope,
}

fn scope<'a>(
    memory: &'a MemoryScope,
    agent: Option<&str>,
    resource: Option<&'a str>,
    thread: Option<&'a str>,
    headers: &HeaderMap,
) -> Result<Scope<'a>, Response> {
    let Some(agent) = agent else {
        return Err(invalid_agent_id(headers));
    };
    if agent != "code-agent" {
        if super::super::factory_scarlett_api_agents::rendered_agent("agents", agent).is_none() {
            return Err(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Agent not found"}),
                headers,
            ));
        }
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Observational Memory is not enabled for this agent"}),
            headers,
        ));
    }
    let Some(resource) = resource.filter(|id| !id.is_empty()) else {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"resourceId is required for observational memory lookup"}),
            headers,
        ));
    };
    Ok(Scope {
        resource,
        thread: thread.filter(|id| !id.is_empty()),
        memory,
    })
}

struct History {
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    offset: i64,
    limit: i64,
}

const MAX_HISTORY_OFFSET: i64 = 10_000;

fn history(query: &Query) -> Result<History, &'static str> {
    let number = |field: &'static str, default| {
        value(query, field).map_or(Ok(default), |raw| raw.parse::<i64>().map_err(|_| field))
    };
    let stamp = |field: &'static str| {
        value(query, field)
            .map(|raw| raw.parse::<DateTime<Utc>>().map_err(|_| field))
            .transpose()
    };
    let limit = number("limit", 5)?;
    let offset = number("offset", 0)?;
    if !(1..=100).contains(&limit) {
        return Err("limit");
    }
    if !(0..=MAX_HISTORY_OFFSET).contains(&offset) {
        return Err("offset");
    }
    Ok(History {
        limit,
        offset,
        from: stamp("from")?,
        to: stamp("to")?,
    })
}

async fn records(
    pool: &PgPool,
    scope: &Scope<'_>,
    history: Option<&History>,
) -> Result<Vec<Value>, ReadError> {
    let key = scarlett_runtime::pg::om_record::lookup_key(scope.thread, scope.resource);
    let sql = format!(
        r#"{RECORD_COLUMNS}
        WHERE "lookupKey"=$1 AND "resourceId"=$2 AND "threadId" IS NOT DISTINCT FROM $3::text AND org_id=$8 AND project_id=$9
          AND ($3 IS NULL OR EXISTS (SELECT FROM scarlett_threads WHERE id=$3 AND "resourceId"=$2 AND org_id=$8 AND project_id=$9))
          AND ($4::timestamptz IS NULL OR "createdAtZ">=$4) AND ($5::timestamptz IS NULL OR "createdAtZ"<=$5)
        ORDER BY "generationCount" DESC, "createdAt" ASC, id ASC LIMIT $6 OFFSET $7"#
    );
    let rows = sqlx::query(&sql)
        .bind(key)
        .bind(scope.resource)
        .bind(scope.thread)
        .bind(history.and_then(|h| h.from))
        .bind(history.and_then(|h| h.to))
        .bind(history.map_or(1, |h| h.limit))
        .bind(history.map_or(0, |h| h.offset))
        .bind(scope.memory.org_id())
        .bind(scope.memory.project_id())
        .fetch_all(pool)
        .await?;
    rows.iter().map(project).collect()
}

pub(super) async fn get(
    pool: &PgPool,
    memory: &MemoryScope,
    query: &Query,
    headers: &HeaderMap,
) -> Response {
    let scope = match scope(
        memory,
        value(query, "agentId"),
        value(query, "resourceId"),
        value(query, "threadId"),
        headers,
    ) {
        Ok(scope) => scope,
        Err(error) => return error,
    };
    let history = match history(query) {
        Ok(page) => page,
        Err(field) => return invalid_query_field(headers, field),
    };
    let (mut head, history) = match tokio::try_join!(
        records(pool, &scope, None),
        records(pool, &scope, Some(&history))
    ) {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!(%error,"Observation read failed");
            return storage_failure(headers);
        }
    };
    let record = match head.pop() {
        Some(record) => record,
        None => Value::Null,
    };
    let mut result = Map::new();
    result.insert("record".into(), record);
    if !history.is_empty() {
        result.insert("history".into(), Value::Array(history));
    }
    native_json(StatusCode::OK, Value::Object(result), headers)
}

pub(super) async fn buffer(
    pool: &PgPool,
    memory: &MemoryScope,
    body: &Value,
    headers: &HeaderMap,
) -> Response {
    for field in ["agentId", "resourceId", "threadId"] {
        if body.get(field).is_some_and(|value| !value.is_string())
            || field == "agentId" && body.get(field).is_none()
        {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":field,"message":"Expected a string"}]}),
                headers,
            );
        }
    }
    let field = |name| body.get(name).and_then(Value::as_str);
    let scope = match scope(
        memory,
        field("agentId"),
        field("resourceId"),
        field("threadId"),
        headers,
    ) {
        Ok(scope) => scope,
        Err(error) => return error,
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    for _ in 0..=120 {
        let mut rows = match tokio::time::timeout_at(deadline, records(pool, &scope, None)).await {
            Ok(Ok(rows)) => rows,
            Ok(Err(_)) => return storage_failure(headers),
            Err(_) => break,
        };
        let record = match rows.pop() {
            Some(record) => record,
            None => Value::Null,
        };
        let buffering = |field| record.get(field).and_then(Value::as_bool) == Some(true);
        if !buffering("isBufferingObservation") && !buffering("isBufferingReflection") {
            return native_json(StatusCode::OK, json!({"record":record}), headers);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    native_json(
        StatusCode::GATEWAY_TIMEOUT,
        json!({"error":"Timed out waiting for observational memory buffering"}),
        headers,
    )
}

const SEARCH: &str = r#"WITH message_docs AS MATERIALIZED (
    SELECT m.id,m.thread_id,m.role,m."createdAtZ",m."createdAt",m."resourceId",
        public.scarlett_message_content(m.content) AS content_doc
    FROM scarlett_messages m
    WHERE m."resourceId"=$1 AND ($2::text IS NULL OR m.thread_id=$2) AND m.org_id=$5 AND m.project_id=$6
), messages AS (
    SELECT d.id,d.thread_id,d.role,coalesce(nullif(t.title,''),d.thread_id) AS title,
        coalesce(d."createdAtZ",d."createdAt" AT TIME ZONE 'UTC') AS stamp,
        CASE jsonb_typeof(d.content_doc)
            WHEN 'string' THEN d.content_doc #>> '{}'
            WHEN 'object' THEN COALESCE((SELECT p->>'text'
                FROM jsonb_array_elements(CASE WHEN jsonb_typeof(d.content_doc->'parts')='array' THEN d.content_doc->'parts' ELSE '[]'::jsonb END)
                    WITH ORDINALITY AS part(p,n) WHERE p->>'type'='text' ORDER BY n LIMIT 1),'')
            ELSE '' END AS content
    FROM message_docs d JOIN scarlett_threads t ON t.id=d.thread_id AND t."resourceId"=d."resourceId" AND t.org_id=$5 AND t.project_id=$6
), contextual AS (
    SELECT *,jsonb_build_object('id',id,'role',role,'content',content,'createdAt',stamp) AS item FROM messages
), ranked AS (
    SELECT *,jsonb_agg(item) OVER (PARTITION BY thread_id ORDER BY stamp,id ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING) AS before_items,
             jsonb_agg(item) OVER (PARTITION BY thread_id ORDER BY stamp,id ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING) AS after_items
    FROM contextual
) SELECT item || jsonb_build_object('threadId',thread_id,'threadTitle',title,'context',jsonb_build_object(
    'before',COALESCE(before_items,'[]'::jsonb),'after',COALESCE(after_items,'[]'::jsonb)))
    FROM ranked WHERE strpos(lower(content),lower($3))>0 ORDER BY stamp DESC,id DESC LIMIT $4"#;

pub(super) async fn search(
    pool: &PgPool,
    memory: &MemoryScope,
    query: &Query,
    headers: &HeaderMap,
) -> Response {
    let Some(text) = value(query, "searchQuery").filter(|s| !s.is_empty() && s.len() <= 4096)
    else {
        return invalid_query_field(headers, "searchQuery");
    };
    let Some(resource) = value(query, "resourceId").filter(|id| !id.is_empty()) else {
        return invalid_query_field(headers, "resourceId");
    };
    let Some(agent) = value(query, "agentId") else {
        return invalid_agent_id(headers);
    };
    if super::super::factory_scarlett_api_agents::rendered_agent("agents", agent).is_none() {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Agent not found"}),
            headers,
        );
    }
    let thread = value(query, "threadId");
    let limit = match value(query, "limit") {
        Some(raw) => match raw.parse::<i64>() {
            Ok(limit) => limit,
            Err(_) => return invalid_query_field(headers, "limit"),
        },
        None => 20,
    };
    if !(1..=100).contains(&limit) {
        return invalid_query_field(headers, "limit");
    }
    let query = sqlx::query_scalar::<_, Value>(SEARCH)
        .bind(resource)
        .bind(thread)
        .bind(text)
        .bind(limit)
        .bind(memory.org_id())
        .bind(memory.project_id());
    let result = async {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '4s'")
            .execute(&mut *tx)
            .await?;
        let rows = query.fetch_all(&mut *tx).await?;
        tx.rollback().await?;
        Ok::<_, sqlx::Error>(rows)
    }
    .await;
    match result {
        Ok(rows) => native_json(
            StatusCode::OK,
            json!({"count":rows.len(),"results":rows,"query":text,"searchScope":if thread.is_some(){"thread"}else{"resource"},"searchType":"text"}),
            headers,
        ),
        Err(error) => {
            tracing::warn!(%error,"Memory search failed");
            storage_failure(headers)
        }
    }
}
