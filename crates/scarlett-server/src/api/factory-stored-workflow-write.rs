use super::{PgPool, StatusCode, Value, json};

fn err(status: StatusCode, message: impl Into<String>) -> (StatusCode, Value) {
    (status, json!({"error":message.into()}))
}

const UPDATE_ACTIVE: &str = r#"UPDATE scarlett_workflow_definitions SET description=$2, metadata=$3,
    "inputSchema"=$4, "outputSchema"=$5, "stateSchema"=$6,
    "requestContextSchema"=$7, graph=$8, schedule=$9, status='active',
    "updatedAt"=now(), "updatedAtZ"=now() WHERE id=$1 AND status='active'"#;
const INSERT_IF_ABSENT: &str = r#"INSERT INTO scarlett_workflow_definitions
    (id,description,metadata,"inputSchema","outputSchema","stateSchema","requestContextSchema",graph,schedule,status,source,"authorId","createdAt","updatedAt")
    VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'active','storage',$10,now(),now())
    ON CONFLICT (id) DO NOTHING"#;

fn save_query<'q>(
    definition: &'q Value,
    statement: &'static str,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    sqlx::query(statement)
        .bind(definition["id"].as_str())
        .bind(definition["description"].as_str())
        .bind(definition.get("metadata"))
        .bind(&definition["inputSchema"])
        .bind(&definition["outputSchema"])
        .bind(definition.get("stateSchema"))
        .bind(definition.get("requestContextSchema"))
        .bind(&definition["graph"])
        .bind(definition.get("schedule"))
}

fn save_query_with_author<'q>(
    definition: &'q Value,
    statement: &'static str,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    save_query(definition, statement).bind(definition["authorId"].as_str())
}

const ROOT_FIELDS: &[&str] = &[
    "id", "authorId", "description", "metadata", "inputSchema", "outputSchema",
    "stateSchema", "requestContextSchema", "graph", "schedule", "dependencies",
];
const DEPENDENCY_FIELDS: &[&str] = &[
    "id", "description", "metadata", "inputSchema", "outputSchema", "stateSchema",
    "requestContextSchema", "graph",
];

fn workflow_id_valid(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', '\0'])
}

fn definition_valid(definition: &Value, root: bool) -> bool {
    let Some(object) = definition.as_object() else {
        return false;
    };
    let fields = if root { ROOT_FIELDS } else { DEPENDENCY_FIELDS };
    object.keys().all(|key| fields.contains(&key.as_str()))
        && definition["id"].as_str().is_some_and(workflow_id_valid)
        && (!root || definition.get("authorId").is_none_or(Value::is_string))
        && definition.get("description").is_none_or(Value::is_string)
        && definition.get("metadata").is_none_or(Value::is_object)
        && definition["inputSchema"].is_object()
        && definition["outputSchema"].is_object()
        && definition.get("stateSchema").is_none_or(Value::is_object)
        && definition.get("requestContextSchema").is_none_or(Value::is_object)
        && definition["graph"].is_array()
        && (!root || definition.get("schedule").is_none_or(|schedule| {
            schedule.is_object()
                || schedule.as_array().is_some_and(|items| items.iter().all(Value::is_object))
        }))
}

const SAVE: &str = r#"INSERT INTO scarlett_workflow_definitions
    (id,description,metadata,"inputSchema","outputSchema","stateSchema","requestContextSchema",graph,schedule,status,source,"authorId","createdAt","updatedAt")
    VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'active','storage',$10,now(),now())
    ON CONFLICT (id) DO UPDATE SET description=EXCLUDED.description, metadata=EXCLUDED.metadata,
        "inputSchema"=EXCLUDED."inputSchema", "outputSchema"=EXCLUDED."outputSchema",
        "stateSchema"=EXCLUDED."stateSchema", "requestContextSchema"=EXCLUDED."requestContextSchema",
        graph=EXCLUDED.graph, schedule=EXCLUDED.schedule, "updatedAt"=now(), "updatedAtZ"=now()"#;

async fn prepare(
    pool: &PgPool,
    config: &Value,
    strict_structure: bool,
) -> Result<Vec<usize>, (StatusCode, Value)> {
    let dependencies = match config.get("dependencies") {
        None => &[][..],
        Some(Value::Array(values)) => values.as_slice(),
        Some(_) => return Err(err(StatusCode::BAD_REQUEST, "Invalid request body")),
    };
    if strict_structure
        && (!definition_valid(config, true)
            || dependencies.iter().any(|definition| !definition_valid(definition, false)))
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid request body"));
    }
    for definition in dependencies.iter().chain(std::iter::once(config)) {
        let (Some(id), Some(graph)) = (
            definition["id"].as_str(),
            definition["graph"].as_array(),
        ) else {
            return Err(err(StatusCode::BAD_REQUEST, "Invalid request body"));
        };
        if id.is_empty()
            || !definition["inputSchema"].is_object()
            || !definition["outputSchema"].is_object()
        {
            return Err(err(StatusCode::BAD_REQUEST, "Invalid request body"));
        }
        if graph.is_empty() {
            if strict_structure {
                return Err(err(StatusCode::BAD_REQUEST, "Invalid request body"));
            }
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Dynamic workflow \"{id}\" failed validation with 1 issue(s):\n- [empty-graph] graph: Workflow graph must contain at least one step."
                ),
            ));
        }
        if strict_structure
            && !scarlett_core::contracts::workflow_structure::validate_workflow_structure(id, graph)
                .is_empty()
        {
            return Err(err(StatusCode::BAD_REQUEST, "Invalid request body"));
        }
    }
    super::super::factory_workflow_preflight::validate(pool, config)
        .await
        .map_err(|error| err(StatusCode::INTERNAL_SERVER_ERROR, error))
}

fn ordered_definitions(config: &Value, order: Vec<usize>) -> impl Iterator<Item = &Value> {
    let dependencies = config["dependencies"].as_array().map_or(&[][..], Vec::as_slice);
    order.into_iter().map(move |index| {
        if index == dependencies.len() {
            config
        } else {
            &dependencies[index]
        }
    })
}

fn success(config: &Value) -> (StatusCode, Value) {
    let dependencies = config["dependencies"].as_array().map_or(&[][..], Vec::as_slice);
    let mut response = json!({"ok":true,"id":config["id"]});
    if !dependencies.is_empty() {
        response["dependencyIds"] = Value::Array(
            dependencies.iter().map(|entry| entry["id"].clone()).collect(),
        );
    }
    (StatusCode::OK, response)
}

pub(in crate::units) async fn save_workflow_definition_if_unchanged(
    pool: &PgPool,
    config: &Value,
    expected: Option<&Value>,
) -> (StatusCode, Value) {
    if config.get("dependencies").is_some() {
        return err(StatusCode::BAD_REQUEST, "Invalid request body");
    }
    if let Err(response) = prepare(pool, config, true).await {
        return response;
    }
    let root_id = config["id"].as_str().unwrap_or_default();
    match persist_if_unchanged(pool, config, root_id, expected).await {
        Ok(()) => success(config),
        Err(GuardedSaveError::Conflict) => {
            err(StatusCode::CONFLICT, "Workflow changed since planning")
        }
        Err(GuardedSaveError::Store(error)) => {
            tracing::error!(%error, "Guarded workflow definition transaction failed");
            err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        }
    }
}

pub(in crate::units) async fn save_workflow_definition(
    pool: &PgPool,
    config: &Value,
) -> (StatusCode, Value) {
    let order = match prepare(pool, config, false).await {
        Ok(order) => order,
        Err(response) => return response,
    };
    if let Err(error) = persist(pool, ordered_definitions(config, order)).await {
        tracing::error!(%error, "Workflow definition transaction failed");
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    }
    success(config)
}

enum GuardedSaveError {
    Conflict,
    Store(sqlx::Error),
}

async fn persist_if_unchanged(
    pool: &PgPool,
    definition: &Value,
    root_id: &str,
    expected: Option<&Value>,
) -> Result<(), GuardedSaveError> {
    let mut tx = pool.begin().await.map_err(GuardedSaveError::Store)?;
    let current = sqlx::query_as::<_, (Value, String)>(
        "SELECT to_jsonb(w), w.status FROM scarlett_workflow_definitions w WHERE w.id=$1 FOR UPDATE",
    )
    .bind(root_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(GuardedSaveError::Store)?;
    let current_active = current
        .as_ref()
        .filter(|(_, status)| status == "active")
        .map(|(record, _)| record);
    if current_active != expected || (expected.is_none() && current.is_some()) {
        return Err(GuardedSaveError::Conflict);
    }
    let affected = if current.is_some() {
        save_query(definition, UPDATE_ACTIVE)
            .execute(&mut *tx)
            .await
            .map_err(GuardedSaveError::Store)?
            .rows_affected()
    } else {
        save_query_with_author(definition, INSERT_IF_ABSENT)
            .execute(&mut *tx)
            .await
            .map_err(GuardedSaveError::Store)?
            .rows_affected()
    };
    if affected != 1 {
        return Err(GuardedSaveError::Conflict);
    }
    tx.commit().await.map_err(GuardedSaveError::Store)
}

async fn persist<'a>(
    pool: &PgPool,
    definitions: impl Iterator<Item = &'a Value>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for definition in definitions {
        save_query_with_author(definition, SAVE)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}
