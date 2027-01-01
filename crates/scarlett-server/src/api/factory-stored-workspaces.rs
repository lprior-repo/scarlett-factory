use super::*;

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
const WORKSPACE_VERSION_JOIN: &str = "LEFT JOIN scarlett_workspace_versions active_version ON active_version.id=w.\"activeVersionId\" AND active_version.\"workspaceId\"=w.id LEFT JOIN scarlett_workspace_versions v ON v.id=COALESCE(active_version.id,(SELECT x.id FROM scarlett_workspace_versions x WHERE x.\"workspaceId\"=w.id ORDER BY x.\"versionNumber\" DESC LIMIT 1))";

async fn resolved_workspace<'e, E>(executor: E, id: &str) -> Result<Option<Value>, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let query = format!(
        "SELECT {WORKSPACE_TIMESTAMP_PROJECTION} AS parent,to_jsonb(v) AS version FROM scarlett_workspaces w {WORKSPACE_VERSION_JOIN} WHERE w.id=$1"
    );
    let row = sqlx::query(&query)
        .bind(id)
        .fetch_optional(executor)
        .await?;
    Ok(row.map(|row| {
        let mut parent = value(&row, "parent");
        let version = value(&row, "version");
        merge_workspace_record(&mut parent, &version);
        strip_nulls(&mut parent, &["metadata"]);
        parent
    }))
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
    id: &str,
) -> Result<Option<Value>, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row = sqlx::query("SELECT to_jsonb(v) AS record FROM scarlett_workspace_versions v WHERE v.\"workspaceId\"=$1 ORDER BY v.\"versionNumber\" DESC LIMIT 1")
        .bind(id)
        .fetch_optional(executor)
        .await?;
    Ok(row.map(|row| value(&row, "record")))
}

async fn create_workspace_version(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"INSERT INTO scarlett_workspace_versions
        (id,"workspaceId","versionNumber",name,description,filesystem,sandbox,mounts,
         search,skills,tools,"autoSync","operationTimeout","changedFields","changeMessage","createdAt")
        VALUES (gen_random_uuid()::text,$1,
            COALESCE((SELECT MAX("versionNumber")+1 FROM scarlett_workspace_versions WHERE "workspaceId"=$1),1),
            COALESCE($2::jsonb->>'name',''),$2::jsonb->>'description',$2::jsonb->'filesystem',
            $2::jsonb->'sandbox',$2::jsonb->'mounts',$2::jsonb->'search',$2::jsonb->'skills',
            $2::jsonb->'tools',COALESCE(($2::jsonb->>'autoSync')::boolean,false),
            ($2::jsonb->>'operationTimeout')::numeric,$3,$4,now() AT TIME ZONE 'UTC')"#)
        .bind(id).bind(config).bind(changed).bind(message).execute(&mut **transaction).await?;
    Ok(())
}

async fn collection_workspace(
    pool: &PgPool,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
) -> Response {
    let author_id = query(uri, "authorId");
    let author_filter_present = author_id.is_some();
    let metadata =
        query(uri, "metadata").and_then(|metadata| serde_json::from_str::<Value>(&metadata).ok());
    let (order_column, direction) = collection_order(uri);
    let page = super::query_num(uri, "page", 0).max(0);
    let per_page = super::query_num(uri, "perPage", 100).clamp(0, 9_007_199_254_740_991);
    let sql = format!(
        "SELECT {WORKSPACE_TIMESTAMP_PROJECTION} AS parent,to_jsonb(v) AS version FROM scarlett_workspaces w {WORKSPACE_VERSION_JOIN} WHERE (NOT $1::boolean OR w.\"authorId\"=$2) AND ($3::jsonb IS NULL OR w.metadata @> $3) ORDER BY w.\"{order_column}\" {direction} OFFSET $4 LIMIT $5"
    );
    let rows = match sqlx::query(&sql)
        .bind(author_filter_present)
        .bind(author_id.as_deref())
        .bind(metadata.as_ref())
        .bind(page.saturating_mul(per_page))
        .bind(per_page)
        .fetch_all(pool)
        .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let total = match sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM scarlett_workspaces WHERE (NOT $1::boolean OR \"authorId\"=$2) AND ($3::jsonb IS NULL OR metadata @> $3)")
        .bind(author_filter_present)
        .bind(author_id.as_deref())
        .bind(metadata.as_ref())
        .fetch_one(pool)
        .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let workspaces = match rows
        .into_iter()
        .map(|row| {
            let mut parent = value(&row, "parent");
            let version = value(&row, "version");
            merge_workspace_record(&mut parent, &version);
            project_workspace(parent, true)
        })
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(workspaces) => workspaces,
        Err(()) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    native_json(
        StatusCode::OK,
        json!({"workspaces":workspaces,"total":total,"page":page,"perPage":per_page,"hasMore":page.saturating_add(1).saturating_mul(per_page)<total}),
        headers,
    )
}

async fn create_workspace(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match read_body(request, headers).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    if !valid_workspace_body(&config, true) {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    }
    let Some(name) = config.get("name").and_then(Value::as_str) else {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive workspace ID from name",
            headers,
        );
    }
    if id.contains('/') {
        return err(
            StatusCode::BAD_REQUEST,
            "Workspace ID must not contain '/'",
            headers,
        );
    }
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_workspaces WHERE id=$1)",
    )
    .bind(&id)
    .fetch_one(pool)
    .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if exists {
        return err(
            StatusCode::CONFLICT,
            format!("Workspace with id {id} already exists"),
            headers,
        );
    }
    let author_id = crate::units::factory_request_auth::LOCAL_USER_ID;
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let inserted = match sqlx::query("INSERT INTO scarlett_workspaces (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\") VALUES ($1,'draft',$2,$3,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC') ON CONFLICT (id) DO NOTHING").bind(&id).bind(author_id).bind(config.get("metadata")).execute(&mut *transaction).await {
        Ok(result) => result.rows_affected() == 1,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", headers),
    };
    if !inserted {
        return err(
            StatusCode::CONFLICT,
            format!("Workspace with id {id} already exists"),
            headers,
        );
    }
    if create_workspace_version(
        &mut transaction,
        &id,
        &config,
        json!([
            "name",
            "description",
            "filesystem",
            "sandbox",
            "mounts",
            "search",
            "skills",
            "tools",
            "autoSync",
            "operationTimeout"
        ]),
        Some("Initial version"),
    )
    .await
    .is_err()
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    let workspace = match resolved_workspace(&mut *transaction, &id).await {
        Ok(Some(workspace)) => match project_workspace(workspace, false) {
            Ok(workspace) => workspace,
            Err(()) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        },
        Ok(None) | Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if transaction.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(StatusCode::OK, workspace, headers)
}

async fn update_workspace(
    pool: &PgPool,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let changes = match read_body(request, headers).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    if !valid_workspace_body(&changes, false) {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    }
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let exists = match sqlx::query("SELECT id FROM scarlett_workspaces WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await
    {
        Ok(row) => row.is_some(),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !exists {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        );
    }
    let Some(current) = (match resolved_workspace(&mut *transaction, id).await {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }) else {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        );
    };
    let fields = WORKSPACE_CONFIG_FIELDS;
    let latest = match latest_workspace_version(&mut *transaction, id).await {
        Ok(version) => version,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let base = latest.as_ref().unwrap_or(&current);
    let mut config = obj();
    for &field in fields {
        if let Some(v) = base.get(field).filter(|value| !value.is_null()) {
            config[field] = v.clone();
        }
    }
    let resolved_metadata = resolve_metadata_patch(&current, &changes);
    let mut changed = Vec::new();
    for &field in fields {
        if let Some(v) = changes.get(field) {
            if config.get(field) != Some(v) {
                changed.push(field)
            }
            config[field] = v.clone();
        }
    }
    if !workspace_config_valid(&config) {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    if !changed.is_empty() {
        let msg = format!("Updated {}", changed.join(", "));
        if create_workspace_version(
            &mut transaction,
            id,
            &config,
            serde_json::to_value(changed).unwrap_or_else(|_| json!([])),
            Some(&msg),
        )
        .await
        .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let metadata_changed = if let Some(metadata) = resolved_metadata.as_ref() {
        let stored_metadata = match sqlx::query_scalar::<_, Option<Value>>(
            "SELECT metadata FROM scarlett_workspaces WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&mut *transaction)
        .await
        {
            Ok(metadata) => metadata,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        stored_metadata.as_ref() != Some(metadata)
    } else {
        false
    };
    if metadata_changed
        && sqlx::query("UPDATE scarlett_workspaces SET metadata=$2,\"updatedAt\"=now() AT TIME ZONE 'UTC' WHERE id=$1").bind(id).bind(resolved_metadata.as_ref()).execute(&mut *transaction).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    let workspace = match resolved_workspace(&mut *transaction, id).await {
        Ok(Some(workspace)) => match project_workspace(workspace, false) {
            Ok(workspace) => workspace,
            Err(()) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        },
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored workspace with id {id} not found"),
                headers,
            );
        }
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if transaction.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(StatusCode::OK, workspace, headers)
}

async fn delete_workspace(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let result = async {
        let mut transaction = pool.begin().await?;
        let exists = sqlx::query("SELECT id FROM scarlett_workspaces WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?
            .is_some();
        if !exists {
            return Ok(false);
        }
        sqlx::query("DELETE FROM scarlett_workspace_versions WHERE \"workspaceId\"=$1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM scarlett_workspaces WHERE id=$1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await.map(|()| true)
    }
    .await;
    if matches!(result, Ok(false)) {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        );
    }
    if result.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"message":format!("Workspace {id} deleted successfully")}),
        headers,
    )
}

pub(super) async fn workspaces(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/workspaces").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_workspace(pool, request.uri(), headers).await,
            Method::POST => create_workspace(pool, request, headers).await,
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let id = tail.trim_start_matches('/');
    if id.contains('/') || id.is_empty() {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => match resolved_workspace(pool, id).await {
            Ok(Some(v)) => match project_workspace(v, false) {
                Ok(workspace) => native_json(StatusCode::OK, workspace, headers),
                Err(()) => err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                ),
            },
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Stored workspace with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        },
        Method::PATCH => update_workspace(pool, id, request, headers).await,
        Method::DELETE => delete_workspace(pool, id, headers).await,
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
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

