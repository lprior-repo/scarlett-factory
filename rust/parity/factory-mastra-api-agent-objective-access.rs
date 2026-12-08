//! Agent, memory, and thread checks that run before every objective operation, in the original's
//! order: agent registration, memory initialization, thread existence, then resource ownership.
//! Lab-measured on `code-agent` and `workflow-builder` (`factory-mastra-registry.json`
//! `memoryResolution`). Mastra has no native FGA provider, so no fine-grained check applies here.

use sqlx::PgPool;

use super::factory_mastra_api_agents::registry;

pub(super) enum AccessError {
    ThreadNotFound,
    OtherResource,
    Storage,
}

/// Whether the agent's memory resolves. `none` means the original's `getMemory()` returns no
/// memory, so the route rejects the request before touching thread state.
pub(super) fn agent_has_memory(agent_id: &str) -> bool {
    registry()
        .get("memoryResolution")
        .and_then(|map| map.get(agent_id))
        .and_then(serde_json::Value::as_str)
        != Some("none")
}

/// Thread existence and `enforceThreadAccess`: a thread owned by a different resource than the
/// `resourceId` query parameter is refused. Empty owners and empty query values skip the check.
pub(super) async fn enforce_thread_access(
    pool: &PgPool,
    thread_id: &str,
    query_resource: Option<&str>,
) -> Result<(), AccessError> {
    let owner: Option<Option<String>> =
        sqlx::query_scalar(r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#)
            .bind(thread_id)
            .fetch_optional(pool)
            .await
            .map_err(|_| AccessError::Storage)?;
    let Some(owner) = owner else {
        return Err(AccessError::ThreadNotFound);
    };
    match (query_resource, owner.as_deref()) {
        (Some(query), Some(owner)) if !owner.is_empty() && query != owner => {
            Err(AccessError::OtherResource)
        }
        _ => Ok(()),
    }
}
