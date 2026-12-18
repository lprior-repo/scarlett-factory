use super::{
    HeaderMap, PgPool, Readiness, Response, StatusCode, Value, ensure_tables, err, json,
    native_json,
};

const SAVE: &str = r#"INSERT INTO mastra_workflow_definitions
    (id,description,metadata,"inputSchema","outputSchema","stateSchema","requestContextSchema",graph,schedule,status,source,"createdAt","updatedAt")
    VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'active','storage',now(),now())
    ON CONFLICT (id) DO UPDATE SET description=EXCLUDED.description, metadata=EXCLUDED.metadata,
        "inputSchema"=EXCLUDED."inputSchema", "outputSchema"=EXCLUDED."outputSchema",
        "stateSchema"=EXCLUDED."stateSchema", "requestContextSchema"=EXCLUDED."requestContextSchema",
        graph=EXCLUDED.graph, schedule=EXCLUDED.schedule, "updatedAt"=now(), "updatedAtZ"=now()"#;

pub(in crate::units) async fn save_workflow_definition(
    pool: &PgPool,
    readiness: &Readiness,
    config: &Value,
    headers: &HeaderMap,
) -> Response {
    let dependencies = match config.get("dependencies") {
        None => &[][..],
        Some(Value::Array(values)) => values.as_slice(),
        Some(_) => return err(StatusCode::BAD_REQUEST, "Invalid request body", headers),
    };
    let definitions = dependencies.iter().chain(std::iter::once(config));
    for definition in definitions.clone() {
        let (Some(id), Some(graph)) = (definition["id"].as_str(), definition["graph"].as_array())
        else {
            return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
        };
        if id.is_empty()
            || !definition["inputSchema"].is_object()
            || !definition["outputSchema"].is_object()
        {
            return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
        }
        if graph.is_empty() {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Dynamic workflow \"{id}\" failed validation with 1 issue(s):\n- [empty-graph] graph: Workflow graph must contain at least one step."
                ),
                headers,
            );
        }
    }
    if let Err(error) = ensure_tables(pool, readiness).await {
        tracing::error!(%error, "Workflow storage unavailable");
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    if let Err(error) = super::super::factory_workflow_preflight::validate(pool, config).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, error, headers);
    }
    if let Err(error) = persist(pool, definitions).await {
        tracing::error!(%error, "Workflow definition transaction failed");
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    let mut response = json!({"ok":true,"id":config["id"]});
    if !dependencies.is_empty() {
        response["dependencyIds"] = Value::Array(
            dependencies
                .iter()
                .map(|entry| entry["id"].clone())
                .collect(),
        );
    }
    native_json(StatusCode::OK, response, headers)
}

async fn persist<'a>(
    pool: &PgPool,
    definitions: impl Iterator<Item = &'a Value>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for definition in definitions {
        sqlx::query(SAVE)
            .bind(definition["id"].as_str())
            .bind(definition["description"].as_str())
            .bind(definition.get("metadata"))
            .bind(&definition["inputSchema"])
            .bind(&definition["outputSchema"])
            .bind(definition.get("stateSchema"))
            .bind(definition.get("requestContextSchema"))
            .bind(&definition["graph"])
            .bind(definition.get("schedule"))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}
