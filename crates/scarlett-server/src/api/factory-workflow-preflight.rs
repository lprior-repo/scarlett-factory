use serde_json::Value;
use sqlx::PgPool;

pub(super) async fn validate(pool: &PgPool, config: &Value) -> Result<Vec<usize>, String> {
    let mut plan = scarlett_core::workflows::prepare(
        config,
        super::factory_mastra_api_agents::registry(),
        super::factory_mastra_api_agents::listing("list-available-classifiers"),
    )?;
    let mut refs = std::mem::take(&mut plan.workflows);
    let agents = std::mem::take(&mut plan.agents);
    let load_error = |error: sqlx::Error| {
        tracing::error!(%error,"workflow references unavailable");
        "Unable to load workflow references".to_owned()
    };
    if !refs.is_empty() {
        let registered = super::factory_mastra_api_workflows::workflow_map()
            .map_err(|_| "Unable to load workflow registry")?;
        refs.retain(|id| {
            if let Some(workflow) = registered.get(*id) {
                plan.resolve_workflow(
                    (*id).to_owned(),
                    workflow["inputSchema"].clone(),
                    workflow["outputSchema"].clone(),
                );
                false
            } else {
                true
            }
        });
        if !refs.is_empty() {
            let rows=sqlx::query_as::<_,(String,Value,Value)>(r#"SELECT id,"inputSchema","outputSchema" FROM mastra_workflow_definitions WHERE status='active' AND id=ANY($1)"#).bind(refs.into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
            for (id, input, output) in rows {
                plan.resolve_workflow(id, input, output);
            }
        }
    }
    if !agents.is_empty() {
        let owned=sqlx::query_scalar::<_,String>(r#"SELECT id FROM mastra_agents WHERE status='published' AND "authorId"=$1 AND id=ANY($2)"#).bind(super::factory_request_auth::LOCAL_USER_ID).bind(agents.into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
        plan.resolve_agents(owned);
    }
    plan.finish()
}
