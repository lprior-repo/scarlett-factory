use axum::{Extension, extract::Request, http::StatusCode, response::Response};
use serde_json::{Value, json};

use super::{ProjectReads, native_json};
use super::contract::agent_api::stored_scope::StoredScope;

const PAGE_SIZE: usize = 100;
const MAX_CURSOR_BYTES: usize = 1024;

pub(super) async fn list_configurations(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let scope = match StoredScope::resolve_for(&request, &storage.pool).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    if request.uri().query().is_some_and(|query| query.len() > 4096) {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":"Memory catalogue query is too large"}), headers);
    }
    let Some(query) = super::query_pairs(&request) else {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid query"}), headers);
    };
    let mut cursors = query.iter().filter(|(key, _)| key == "after");
    let after = cursors.next().map_or("", |(_, value)| value.as_ref());
    if after.len() > MAX_CURSOR_BYTES || after.contains('\0') || cursors.next().is_some() {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid memory catalogue cursor"}), headers);
    }
    let rows = sqlx::query_as::<_, (String, String, Value)>(r#"
        SELECT a.id,v.id,jsonb_strip_nulls(jsonb_build_object(
            'readOnly',CASE WHEN jsonb_typeof(v.config#>'{options,readOnly}')='boolean' THEN v.config#>'{options,readOnly}' END,
            'lastMessages',CASE WHEN jsonb_typeof(v.config#>'{options,lastMessages}') IN ('boolean','number') THEN v.config#>'{options,lastMessages}' END))
        FROM scarlett_agents a
        CROSS JOIN LATERAL (
            SELECT id, CASE WHEN memory->>'type'='inline' THEN memory->'config' ELSE memory END AS config,
                   memory->>'type' AS kind
            FROM scarlett_agent_versions
            WHERE org_id=a.org_id AND project_id=a.project_id AND "agentId"=a.id
            ORDER BY (id=a."activeVersionId") IS TRUE DESC,"versionNumber" DESC LIMIT 1
        ) v
        WHERE a.org_id=$1 AND a.project_id=$2 AND a.status='published'
          AND (a."authorId"=$3 OR a.visibility='public')
          AND a.id COLLATE "C">$4 AND octet_length(a.id)<=$5 AND octet_length(v.id)<=$5
          AND a.id NOT IN ('code-agent','workflow-builder')
          AND (v.kind IS NULL OR v.kind='inline') AND jsonb_typeof(v.config)='object'
        ORDER BY a.id COLLATE "C" LIMIT $6"#)
        .bind(scope.org_id()).bind(scope.project_id()).bind(scope.user_id())
        .bind(after).bind(MAX_CURSOR_BYTES as i32).bind((PAGE_SIZE + 1) as i64)
        .fetch_all(&storage.pool).await;
    let Ok(rows) = rows else {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Could not read memory configurations"}), headers);
    };
    let next = if rows.len() > PAGE_SIZE {
        rows.get(PAGE_SIZE - 1).map(|(id, _, _)| id.as_str())
    } else {
        None
    };
    let mut configurations = Vec::new();
    if after.is_empty() {
        configurations.push(json!({"agentId":"code-agent","source":"code","options":{}}));
    }
    configurations.extend(rows.iter().take(PAGE_SIZE).map(|(id, version, options)| {
        json!({"agentId":id,"versionId":version,"source":"stored","options":options})
    }));
    native_json(StatusCode::OK, json!({"configurations":configurations,"nextCursor":next}), headers)
}
