use super::{error, native_json};
use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

pub(super) async fn read(
    pool: &PgPool,
    provider: &str,
    connection: &str,
    user: &str,
    toolkit: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let agents = sqlx::query_scalar::<_, Value>(
        r#"SELECT (
             SELECT COALESCE(jsonb_agg(jsonb_build_object('id', a.id, 'name', COALESCE(v.name, a.id)) ORDER BY a.id), '[]'::jsonb)
             FROM public.scarlett_agents a
             JOIN LATERAL (
                 SELECT name, "toolProviders" -> $1::text -> 'connections' AS slots
                 FROM public.scarlett_agent_versions
                 WHERE "agentId" = a.id
                 ORDER BY (id = a."activeVersionId") DESC NULLS LAST, "versionNumber" DESC
                 LIMIT 1
             ) v ON true
             WHERE EXISTS (
                 SELECT 1 FROM jsonb_each(CASE WHEN jsonb_typeof(v.slots) = 'object' THEN v.slots ELSE '{}'::jsonb END) slot
                 WHERE ($4::text IS NULL OR slot.key = $4)
                   AND jsonb_typeof(slot.value) = 'array'
                   AND slot.value @> jsonb_build_array(jsonb_build_object('connectionId', $2::text))
             )
           ) WHERE EXISTS (
             SELECT 1 FROM public.scarlett_tool_provider_connections
             WHERE "providerId" = $1 AND "connectionId" = $2 AND ("authorId" = $3 OR scope = 'shared')
           )"#,
    )
    .bind(provider)
    .bind(connection)
    .bind(user)
    .bind(toolkit.filter(|key| !key.is_empty()))
    .fetch_optional(pool)
    .await;
    match agents {
        Ok(Some(agents)) => native_json(StatusCode::OK, json!({"agents": agents}), headers),
        Ok(None) => error(
            StatusCode::FORBIDDEN,
            "You do not have permission to view usage for this connection",
            headers,
        ),
        Err(cause) => {
            tracing::warn!(%cause, "Could not list tool provider connection usage");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error listing tool provider connection usage",
                headers,
            )
        }
    }
}
