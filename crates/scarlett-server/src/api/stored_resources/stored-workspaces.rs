use super::*;
use crate::units::stored_agents::{hono_param, storage_failure};
use crate::units::contract::agent_api::stored_query::QueryReader;
use sqlx::{Postgres, QueryBuilder};

fn exact_fields(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| allowed.contains(&key.as_str())))
}

fn workspace_provider_config_valid(value: &Value) -> bool {
    exact_fields(value, &["provider", "config"])
        && value.get("provider").is_some_and(Value::is_string)
        && value.get("config").is_some_and(Value::is_object)
}

fn workspace_search_valid(value: &Value) -> bool {
    let allowed = [
        "vectorProvider",
        "vectorConfig",
        "embedderProvider",
        "embedderModel",
        "embedderConfig",
        "bm25",
        "searchIndexName",
        "autoIndexPaths",
    ];
    exact_fields(value, &allowed)
        && [
            "vectorProvider",
            "embedderProvider",
            "embedderModel",
            "searchIndexName",
        ]
        .iter()
        .all(|field| value.get(*field).is_none_or(Value::is_string))
        && ["vectorConfig", "embedderConfig"]
            .iter()
            .all(|field| value.get(*field).is_none_or(Value::is_object))
        && value.get("bm25").is_none_or(|bm25| {
            bm25.is_boolean()
                || (exact_fields(bm25, &["k1", "b"])
                    && ["k1", "b"]
                        .iter()
                        .all(|field| bm25.get(*field).is_none_or(Value::is_number)))
        })
        && value.get("autoIndexPaths").is_none_or(|paths| {
            paths
                .as_array()
                .is_some_and(|paths| paths.iter().all(Value::is_string))
        })
}

fn workspace_tools_valid(value: &Value) -> bool {
    exact_fields(value, &["enabled", "requireApproval", "tools"])
        && ["enabled", "requireApproval"]
            .iter()
            .all(|field| value.get(*field).is_none_or(Value::is_boolean))
        && value.get("tools").is_none_or(|tools| {
            tools.as_object().is_some_and(|tools| {
                tools.values().all(|tool| {
                    exact_fields(
                        tool,
                        &["enabled", "requireApproval", "requireReadBeforeWrite"],
                    ) && ["enabled", "requireApproval", "requireReadBeforeWrite"]
                        .iter()
                        .all(|field| tool.get(*field).is_none_or(Value::is_boolean))
                })
            })
        })
}

fn workspace_field_valid(field: &str, value: &Value) -> bool {
    match field {
        "name" | "description" => value.is_string(),
        "filesystem" | "sandbox" => workspace_provider_config_valid(value),
        "mounts" => value
            .as_object()
            .is_some_and(|mounts| mounts.values().all(workspace_provider_config_valid)),
        "search" => workspace_search_valid(value),
        "skills" => value
            .as_array()
            .is_some_and(|skills| skills.iter().all(Value::is_string)),
        "tools" => workspace_tools_valid(value),
        "autoSync" => value.is_boolean(),
        "operationTimeout" => value.is_number(),
        _ => false,
    }
}

const WORKSPACE_CONFIG_FIELDS: &[&str] = &[
    "name",
    "description",
    "filesystem",
    "sandbox",
    "mounts",
    "search",
    "skills",
    "tools",
    "autoSync",
    "operationTimeout",
];

fn workspace_fields_valid(workspace: &Value) -> bool {
    WORKSPACE_CONFIG_FIELDS.iter().all(|field| {
        workspace
            .get(*field)
            .is_none_or(|value| workspace_field_valid(field, value))
    })
}

fn workspace_config_valid(config: &Value) -> bool {
    exact_fields(config, WORKSPACE_CONFIG_FIELDS) && workspace_fields_valid(config)
}

fn valid_workspace_body(body: &Value, create: bool) -> bool {
    const CREATE_FIELDS: &[&str] = &[
        "id",
        "authorId",
        "metadata",
        "name",
        "description",
        "filesystem",
        "sandbox",
        "mounts",
        "search",
        "skills",
        "tools",
        "autoSync",
        "operationTimeout",
    ];
    const PATCH_FIELDS: &[&str] = &[
        "metadata",
        "name",
        "description",
        "filesystem",
        "sandbox",
        "mounts",
        "search",
        "skills",
        "tools",
        "autoSync",
        "operationTimeout",
    ];
    let allowed = if create { CREATE_FIELDS } else { PATCH_FIELDS };
    exact_fields(body, allowed)
        && (!create || body.get("name").is_some_and(Value::is_string))
        && ["id", "authorId"]
            .iter()
            .all(|field| body.get(*field).is_none_or(Value::is_string))
        && body.get("metadata").is_none_or(Value::is_object)
        && workspace_fields_valid(body)
}

fn project_workspace(mut workspace: Value, runtime_registered: bool) -> Result<Value, ()> {
    const FIELDS: &[&str] = &[
        "id",
        "status",
        "activeVersionId",
        "resolvedVersionId",
        "authorId",
        "metadata",
        "createdAt",
        "updatedAt",
        "name",
        "description",
        "filesystem",
        "sandbox",
        "mounts",
        "search",
        "skills",
        "tools",
        "autoSync",
        "operationTimeout",
    ];
    let Some(object) = workspace.as_object_mut() else {
        return Err(());
    };
    object.retain(|field, _| FIELDS.contains(&field.as_str()));
    strip_nulls(
        &mut workspace,
        &[
            "metadata",
            "filesystem",
            "sandbox",
            "mounts",
            "search",
            "skills",
            "tools",
            "operationTimeout",
        ],
    );
    if runtime_registered {
        workspace["runtimeRegistered"] = json!(false);
    }
    if !workspace.get("id").is_some_and(Value::is_string)
        || !workspace.get("status").is_some_and(Value::is_string)
        || !workspace.get("createdAt").is_some_and(valid_datetime)
        || !workspace.get("updatedAt").is_some_and(valid_datetime)
        || !workspace.get("name").is_some_and(Value::is_string)
        || workspace
            .get("activeVersionId")
            .is_some_and(|value| !value.is_null() && !value.is_string())
        || workspace
            .get("resolvedVersionId")
            .is_some_and(|value| !value.is_string())
        || workspace
            .get("authorId")
            .is_some_and(|value| !value.is_null() && !value.is_string())
        || workspace
            .get("metadata")
            .is_some_and(|value| !value.is_object())
        || !WORKSPACE_CONFIG_FIELDS.iter().all(|field| {
            workspace.get(*field).is_none_or(|value| {
                (field == &"description" && value.is_null()) || workspace_field_valid(field, value)
            })
        })
    {
        return Err(());
    }
    Ok(workspace)
}

fn valid_datetime(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|value| chrono::DateTime::parse_from_rfc3339(value).is_ok())
}

const WORKSPACE_TIMESTAMP_PROJECTION: &str = "jsonb_set(jsonb_set(to_jsonb(w),'{createdAt}',to_jsonb(to_char(w.\"createdAt\",'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'))),'{updatedAt}',to_jsonb(to_char(w.\"updatedAt\",'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')))";
const WORKSPACE_VERSION_JOIN: &str = "LEFT JOIN LATERAL (SELECT x.* FROM scarlett_workspace_versions x WHERE x.org_id=w.org_id AND x.project_id=w.project_id AND x.\"workspaceId\"=w.id ORDER BY (x.id=w.\"activeVersionId\") IS TRUE DESC,x.\"versionNumber\" DESC LIMIT 1) v ON TRUE";

async fn resolved_workspace<'e, E>(
    executor: E,
    scope: &StoredScope,
    id: &str,
) -> Result<Option<Value>, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = Postgres>,
{
    let query = format!(
        "SELECT {WORKSPACE_TIMESTAMP_PROJECTION} AS parent,to_jsonb(v) AS version FROM scarlett_workspaces w {WORKSPACE_VERSION_JOIN} WHERE w.id=$1 AND w.org_id=$2 AND w.project_id=$3::uuid"
    );
    let row = sqlx::query(&query)
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(executor)
        .await?;
    row.map(|row| {
        let mut parent = value(&row, "parent")?;
        let version = value(&row, "version")?;
        merge_workspace_record(&mut parent, &version);
        strip_nulls(&mut parent, &["metadata"]);
        Ok(parent)
    }).transpose()
}

fn denied(headers: &HeaderMap) -> Response {
    err(StatusCode::NOT_FOUND, "Not found", headers)
}

fn missing(id: &str, headers: &HeaderMap) -> Response {
    err(
        StatusCode::NOT_FOUND,
        format!("Stored workspace with id {id} not found"),
        headers,
    )
}

fn corrupt(headers: &HeaderMap) -> Response {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}

fn may(scope: &StoredScope, action: StoredAction, workspace: &Value) -> bool {
    scope.allows(action, workspace["authorId"].as_str(), false)
}

async fn writable_workspace(
    transaction: &mut sqlx::Transaction<'_, Postgres>,
    scope: &StoredScope,
    id: &str,
    action: StoredAction,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    sqlx::query(
        "SELECT 1 FROM scarlett_workspaces WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid FOR UPDATE",
    )
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(&mut **transaction)
    .await
    .map_err(|error| storage_failure(&error, headers))?;
    match resolved_workspace(&mut **transaction, scope, id).await {
        Ok(Some(workspace)) if may(scope, action, &workspace) => Ok(workspace),
        Ok(Some(_)) => Err(denied(headers)),
        Ok(None) => Err(missing(id, headers)),
        Err(error) => Err(storage_failure(&error, headers)),
    }
}

fn merge_workspace_record(parent: &mut Value, version: &Value) {
    merge(
        parent,
        version,
        &[
            "name",
            "description",
            "filesystem",
            "sandbox",
            "mounts",
            "search",
            "skills",
            "tools",
            "autoSync",
            "operationTimeout",
        ],
    );
    strip(parent, &["createdAtZ", "updatedAtZ"]);
    set_resolved_version_id(parent, version);
    copy_nullable(parent, version, "description");
    if parent.get("autoSync").is_none_or(Value::is_null) {
        parent["autoSync"] = json!(false);
    }
}

async fn latest_workspace_version<'e, E>(
    executor: E,
    scope: &StoredScope,
    id: &str,
) -> Result<Option<Value>, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = Postgres>,
{
    sqlx::query_scalar(
        "SELECT to_jsonb(v) FROM scarlett_workspace_versions v WHERE v.\"workspaceId\"=$1 AND v.org_id=$2 AND v.project_id=$3::uuid ORDER BY v.\"versionNumber\" DESC LIMIT 1",
    )
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .fetch_optional(executor)
    .await
}

async fn create_workspace_version(
    transaction: &mut sqlx::Transaction<'_, Postgres>,
    scope: &StoredScope,
    id: &str,
    config: &Value,
    changed: &[&str],
    message: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_workspace_versions
        (id,"workspaceId",org_id,project_id,"versionNumber",name,description,filesystem,sandbox,mounts,
         search,skills,tools,"autoSync","operationTimeout","changedFields","changeMessage","createdAt")
        VALUES (gen_random_uuid()::text,$1,$5,$6::uuid,
            COALESCE((SELECT MAX("versionNumber")+1 FROM scarlett_workspace_versions
                WHERE "workspaceId"=$1 AND org_id=$5 AND project_id=$6::uuid),1),
            COALESCE($2::jsonb->>'name',''),$2::jsonb->>'description',$2::jsonb->'filesystem',
            $2::jsonb->'sandbox',$2::jsonb->'mounts',$2::jsonb->'search',$2::jsonb->'skills',
            $2::jsonb->'tools',COALESCE(($2::jsonb->>'autoSync')::boolean,false),
            ($2::jsonb->>'operationTimeout')::numeric,$3,$4,now() AT TIME ZONE 'UTC')"#,
    )
    .bind(id)
    .bind(config)
    .bind(json!(changed))
    .bind(message)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn collection_workspace(
    pool: &PgPool,
    scope: &StoredScope,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let mut reader = QueryReader::new(query);
    let page = reader.page(100);
    let order = reader.order(&["createdAt", "updatedAt"], "createdAt", false);
    let author = reader.text("authorId").filter(|author| !author.is_empty());
    let metadata = reader.metadata();
    if let Err(refused) = reader.finish(headers) {
        return *refused;
    }
    let mut sql = QueryBuilder::<Postgres>::new(
        "WITH eligible AS (SELECT a.* FROM scarlett_workspaces a WHERE ",
    );
    scope.push(&mut sql, "a");
    scope
        .author_filter(author.as_deref(), false)
        .push(&mut sql, StoredResource::Workspaces);
    if let Some(metadata) = &metadata {
        sql.push(" AND a.metadata @> ").push_bind(metadata);
    }
    let (field, direction) = (order.field, order.direction);
    sql.push(format!(
        "), total AS (SELECT COUNT(*) AS total FROM eligible), \
         w AS (SELECT * FROM eligible ORDER BY \"{field}\" {direction},id ASC LIMIT "
    ))
    .push_bind(page.per_page)
    .push(" OFFSET ")
    .push_bind(page.offset())
    .push(format!(
        ") SELECT CASE WHEN w.id IS NOT NULL THEN {WORKSPACE_TIMESTAMP_PROJECTION} END AS parent,\
         to_jsonb(v) AS version,total.total FROM total LEFT JOIN w ON TRUE {WORKSPACE_VERSION_JOIN} \
         ORDER BY w.\"{field}\" {direction} NULLS LAST,w.id ASC NULLS LAST"
    ));
    let rows = match sql.build().fetch_all(pool).await {
        Ok(rows) => rows,
        Err(error) => return storage_failure(&error, headers),
    };
    let total = match rows.first().map(|row| row.try_get::<i64, _>("total")).transpose() {
        Ok(Some(total)) => total,
        Ok(None) => 0,
        Err(error) => return storage_failure(&error, headers),
    };
    let mut workspaces = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut parent = match value(row, "parent") {
            Ok(value) => value,
            Err(error) => return storage_failure(&error, headers),
        };
        if parent.is_null() {
            continue;
        }
        let version = match value(row, "version") {
            Ok(value) => value,
            Err(error) => return storage_failure(&error, headers),
        };
        merge_workspace_record(&mut parent, &version);
        match project_workspace(parent, true) {
            Ok(workspace) => workspaces.push(workspace),
            Err(()) => return corrupt(headers),
        }
    }
    native_json(
        StatusCode::OK,
        json!({
            "workspaces":workspaces,
            "total":total,
            "page":page.page,
            "perPage":page.per_page,
            "hasMore":page.has_more(total)
        }),
        headers,
    )
}

async fn create_workspace(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let config = match read_body(request, headers).await {
        Ok(config) if valid_workspace_body(&config, true) => config,
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let id = match config["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => id.to_owned(),
        None => slug(config["name"].as_str().unwrap_or_default()),
    };
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive workspace ID from name. Please provide an explicit id.",
            headers,
        );
    }
    if id.contains('\0') {
        return invalid_body(headers);
    }
    match insert_workspace(pool, scope, &id, &config).await {
        Ok(Some(workspace)) => match project_workspace(workspace, false) {
            Ok(workspace) => native_json(StatusCode::OK, workspace, headers),
            Err(()) => corrupt(headers),
        },
        Ok(None) => err(
            StatusCode::CONFLICT,
            format!("Workspace with id {id} already exists"),
            headers,
        ),
        Err(error) => storage_failure(&error, headers),
    }
}

async fn insert_workspace(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    config: &Value,
) -> Result<Option<Value>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO scarlett_workspaces (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\",org_id,project_id) VALUES ($1,'draft',$2,$3,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC',$4,$5::uuid) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(scope.user_id())
    .bind(config.get("metadata"))
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(&mut *transaction)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(None);
    }
    create_workspace_version(
        &mut transaction,
        scope,
        id,
        config,
        WORKSPACE_CONFIG_FIELDS,
        "Initial version",
    )
    .await?;
    let workspace = resolved_workspace(&mut *transaction, scope, id).await?;
    transaction.commit().await?;
    Ok(workspace)
}

async fn update_workspace(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let changes = match read_body(request, headers).await {
        Ok(changes) if valid_workspace_body(&changes, false) => changes,
        Ok(_) => return Err(invalid_body(headers)),
        Err(response) => return Err(response),
    };
    let failed = |error: sqlx::Error| storage_failure(&error, headers);
    let mut transaction = pool.begin().await.map_err(failed)?;
    let current =
        writable_workspace(&mut transaction, scope, id, StoredAction::Edit, headers).await?;
    let latest = latest_workspace_version(&mut *transaction, scope, id)
        .await
        .map_err(failed)?;
    let base = latest.as_ref().unwrap_or(&current);
    let mut config = obj();
    let mut changed = Vec::new();
    for &field in WORKSPACE_CONFIG_FIELDS {
        let before = base.get(field).filter(|value| !value.is_null());
        let after = changes.get(field).or(before);
        if after != before {
            changed.push(field);
        }
        if let Some(after) = after {
            config[field] = after.clone();
        }
    }
    if !workspace_config_valid(&config) {
        return Err(corrupt(headers));
    }
    if !changed.is_empty() {
        let message = format!("Updated {}", changed.join(", "));
        create_workspace_version(&mut transaction, scope, id, &config, &changed, &message)
            .await
            .map_err(failed)?;
    }
    let metadata = resolve_metadata_patch(&current, &changes);
    if metadata.is_some() && metadata.as_ref() != current.get("metadata") {
        sqlx::query("UPDATE scarlett_workspaces SET metadata=$4,\"updatedAt\"=now() AT TIME ZONE 'UTC' WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid")
            .bind(id)
            .bind(scope.org_id())
            .bind(scope.project_key())
            .bind(metadata)
            .execute(&mut *transaction)
            .await
            .map_err(failed)?;
    }
    let workspace = resolved_workspace(&mut *transaction, scope, id)
        .await
        .map_err(failed)?
        .ok_or_else(|| missing(id, headers))?;
    let workspace = project_workspace(workspace, false).map_err(|()| corrupt(headers))?;
    transaction.commit().await.map_err(failed)?;
    Ok(workspace)
}

async fn delete_workspace(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let failed = |error: sqlx::Error| storage_failure(&error, headers);
    let mut transaction = pool.begin().await.map_err(failed)?;
    writable_workspace(&mut transaction, scope, id, StoredAction::Delete, headers).await?;
    for statement in [
        "DELETE FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1 AND org_id=$2 AND project_id=$3::uuid",
        "DELETE FROM scarlett_workspaces WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid",
    ] {
        sqlx::query(statement)
            .bind(id)
            .bind(scope.org_id())
            .bind(scope.project_key())
            .execute(&mut *transaction)
            .await
            .map_err(failed)?;
    }
    transaction.commit().await.map_err(failed)?;
    Ok(json!({"success":true,"message":format!("Workspace {id} deleted successfully")}))
}

async fn read_workspace(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let workspace = resolved_workspace(pool, scope, id)
        .await
        .map_err(|error| storage_failure(&error, headers))?
        .ok_or_else(|| missing(id, headers))?;
    if !may(scope, StoredAction::Read, &workspace) {
        return Err(denied(headers));
    }
    project_workspace(workspace, false).map_err(|()| corrupt(headers))
}

pub(super) async fn workspaces(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let scope = match StoredScope::require(request.extensions(), headers) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let path = crate::units::raw_uri(&request).path().to_owned();
    let method = request.method().clone();
    let not_allowed = || {
        err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        )
    };
    let tail = path.strip_prefix("/api/stored/workspaces").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_workspace(pool, &scope, request.uri().query(), headers).await,
            Method::POST => create_workspace(pool, &scope, request, headers).await,
            _ => not_allowed(),
        };
    }
    let id = tail.strip_prefix('/').unwrap_or_default();
    if id.contains('/') || id.is_empty() {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    let id = hono_param(id);
    let id = id.as_str();
    if id.contains('\0') {
        return missing(id, headers);
    }
    let result = match method {
        Method::GET => read_workspace(pool, &scope, id, headers).await,
        Method::PATCH => update_workspace(pool, &scope, id, request, headers).await,
        Method::DELETE => delete_workspace(pool, &scope, id, headers).await,
        _ => return not_allowed(),
    };
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(refused) => refused,
    }
}

fn collection_order(uri: &axum::http::Uri) -> (&'static str, &'static str) {
    let order_column = if query(uri, "orderBy[field]").as_deref() == Some("updatedAt") {
        "updatedAt"
    } else {
        "createdAt"
    };
    let direction = if query(uri, "orderBy[direction]").as_deref() == Some("ASC") {
        "ASC"
    } else {
        "DESC"
    };
    (order_column, direction)
}

fn resolve_metadata_patch(current: &Value, changes: &Value) -> Option<Value> {
    changes.get("metadata").map(|patch| {
        if let Some(patch) = patch.as_object() {
            let mut metadata = current
                .get("metadata")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            metadata.extend(patch.clone());
            Value::Object(metadata)
        } else {
            patch.clone()
        }
    })
}
