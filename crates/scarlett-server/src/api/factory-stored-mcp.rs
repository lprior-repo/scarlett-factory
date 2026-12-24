use super::*;

const MCP_CLIENT_FIELDS: &[&str] = &[
    "id",
    "status",
    "activeVersionId",
    "authorId",
    "metadata",
    "createdAt",
    "updatedAt",
    "name",
    "description",
    "servers",
];
const MCP_VERSION_FIELDS: &[&str] = &[
    "id",
    "mcpClientId",
    "versionNumber",
    "name",
    "description",
    "servers",
    "changedFields",
    "changeMessage",
    "createdAt",
];

fn shape_mcp_client(mut value: Value) -> Value {
    normalize_date_time(&mut value, "createdAt", "createdAtZ");
    normalize_date_time(&mut value, "updatedAt", "updatedAtZ");
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| MCP_CLIENT_FIELDS.contains(&key.as_str()));
        for field in ["activeVersionId", "authorId", "metadata", "description"] {
            if object.get(field).is_some_and(Value::is_null) {
                object.remove(field);
            }
        }
    }
    value
}

fn shape_mcp_version(mut value: Value) -> Value {
    normalize_date_time(&mut value, "createdAt", "createdAtZ");
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| MCP_VERSION_FIELDS.contains(&key.as_str()));
        for field in ["description", "changedFields", "changeMessage"] {
            if object.get(field).is_some_and(Value::is_null) {
                object.remove(field);
            }
        }
    }
    value
}

fn valid_server_configs(servers: &Value) -> bool {
    let Some(servers) = servers.as_object() else {
        return false;
    };
    servers.values().all(|server| {
        let Some(server) = server.as_object() else {
            return false;
        };
        let valid_type = server
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| matches!(kind, "stdio" | "http"));
        let valid_fields = server.keys().all(|key| {
            matches!(
                key.as_str(),
                "type" | "command" | "args" | "env" | "url" | "timeout"
            )
        });
        let valid_values = server.iter().all(|(key, value)| match key.as_str() {
            "type" | "command" | "url" => value.is_string(),
            "args" => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            "env" => value
                .as_object()
                .is_some_and(|env| env.values().all(Value::is_string)),
            "timeout" => value.as_f64().is_some_and(|timeout| timeout >= 0.0),
            _ => true,
        });
        valid_type && valid_fields && valid_values
    })
}

fn valid_client_body(body: &Value, create: bool) -> bool {
    let Some(object) = body.as_object() else {
        return false;
    };
    let allowed = if create {
        &[
            "id",
            "authorId",
            "metadata",
            "name",
            "description",
            "servers",
        ][..]
    } else {
        &["authorId", "metadata", "name", "description", "servers"][..]
    };
    object.keys().all(|key| allowed.contains(&key.as_str()))
        && (!create || body.get("name").is_some_and(Value::is_string))
        && (!create || body.get("servers").is_some_and(valid_server_configs))
        && object.iter().all(|(key, value)| match key.as_str() {
            "id" | "authorId" | "name" | "description" => value.is_string(),
            "metadata" => value.is_object(),
            "servers" => valid_server_configs(value),
            _ => false,
        })
}

fn valid_change_message_body(body: &Value) -> bool {
    body.as_object().is_some_and(|object| {
        object.keys().all(|key| key == "changeMessage")
            && object.len() <= 1
            && object.get("changeMessage").is_none_or(|message| {
                message
                    .as_str()
                    .is_some_and(|message| message.chars().count() <= 500)
            })
    })
}

fn valid_bracketed_order(uri: &axum::http::Uri, fields: &[&str]) -> bool {
    let mut field = None;
    let mut direction = None;
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "orderBy[field]" => {
                if field.replace(value.into_owned()).is_some() {
                    return false;
                }
            }
            "orderBy[direction]" if direction.replace(value.into_owned()).is_some() => {
                return false;
            }
            _ => {}
        }
    }
    field.as_deref().is_none_or(|value| fields.contains(&value))
        && direction
            .as_deref()
            .is_none_or(|value| matches!(value, "ASC" | "DESC"))
}

fn version_collection_order(uri: &axum::http::Uri) -> (&'static str, &'static str) {
    let order_column = if query(uri, "orderBy[field]").as_deref() == Some("createdAt") {
        "createdAt"
    } else {
        "versionNumber"
    };
    let direction = if query(uri, "orderBy[direction]").as_deref() == Some("ASC") {
        "ASC"
    } else {
        "DESC"
    };
    (order_column, direction)
}

pub(super) fn collection_order(uri: &axum::http::Uri) -> (&'static str, &'static str) {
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

pub(super) fn resolve_metadata_patch(current: &Value, changes: &Value) -> Option<Value> {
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

fn resolved_status_query(uri: &axum::http::Uri) -> Result<String, String> {
    match query(uri, "status") {
        None => Ok("published".to_owned()),
        Some(status) if matches!(status.as_str(), "draft" | "published" | "archived") => Ok(status),
        Some(_) => Err("Invalid enum value".to_owned()),
    }
}

fn shape_resolved_mcp(row: sqlx::postgres::PgRow) -> Value {
    let mut parent = value(&row, "parent");
    let version = value(&row, "version");
    merge(&mut parent, &version, &["name", "description", "servers"]);
    strip_nulls(&mut parent, &["metadata", "description"]);
    shape_mcp_client(parent)
}

async fn resolved_mcp(pool: &PgPool, id: &str, status: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(c)||jsonb_build_object('createdAtZ',c.\"createdAtZ\",'updatedAtZ',c.\"updatedAtZ\") AS parent,to_jsonb(v) AS version FROM scarlett_mcp_clients c LEFT JOIN scarlett_mcp_client_versions v ON v.id=CASE WHEN $2='draft' THEN (SELECT x.id FROM scarlett_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1) ELSE COALESCE(c.\"activeVersionId\",(SELECT x.id FROM scarlett_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) END WHERE c.id=$1")
        .bind(id).bind(status).fetch_optional(pool).await?;
    Ok(row.map(shape_resolved_mcp))
}

async fn resolved_mcp_in(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    status: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(c)||jsonb_build_object('createdAtZ',c.\"createdAtZ\",'updatedAtZ',c.\"updatedAtZ\") AS parent,to_jsonb(v) AS version FROM scarlett_mcp_clients c LEFT JOIN scarlett_mcp_client_versions v ON v.id=CASE WHEN $2='draft' THEN (SELECT x.id FROM scarlett_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1) ELSE COALESCE(c.\"activeVersionId\",(SELECT x.id FROM scarlett_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) END WHERE c.id=$1")
        .bind(id).bind(status).fetch_optional(&mut **transaction).await?;
    Ok(row.map(shape_resolved_mcp))
}

async fn create_mcp_version_in(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let parent = sqlx::query_scalar::<_, String>(
        "SELECT id FROM scarlett_mcp_clients WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **transaction)
    .await?;
    if parent.is_none() {
        return Ok(None);
    }
    let row = sqlx::query("INSERT INTO scarlett_mcp_client_versions (id,\"mcpClientId\",\"versionNumber\",name,description,servers,\"changedFields\",\"changeMessage\",\"createdAt\") VALUES (gen_random_uuid()::text,$1,COALESCE((SELECT MAX(\"versionNumber\")+1 FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1),1),COALESCE($2::jsonb->>'name',''),$2::jsonb->>'description',COALESCE($2::jsonb->'servers','{}'::jsonb),$3,$4,now()) RETURNING to_jsonb(scarlett_mcp_client_versions.*)||jsonb_build_object('createdAtZ',\"createdAtZ\") AS record")
        .bind(id)
        .bind(config)
        .bind(changed)
        .bind(message)
        .fetch_one(&mut **transaction)
        .await?;
    Ok(Some(shape_mcp_version(value(&row, "record"))))
}

async fn create_mcp_version(
    pool: &PgPool,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let version = create_mcp_version_in(&mut transaction, id, config, changed, message).await?;
    transaction.commit().await?;
    Ok(version)
}

async fn latest_mcp_version(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS record FROM scarlett_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 ORDER BY v.\"versionNumber\" DESC LIMIT 1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|row| shape_mcp_version(value(&row, "record"))))
}

async fn list_versions_mcp(
    pool: &PgPool,
    id: &str,
    order_by: &str,
    direction: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let order_column = match order_by {
        "createdAt" => "createdAtZ",
        _ => "versionNumber",
    };
    let rows = sqlx::query(&format!(
        "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS record FROM scarlett_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 ORDER BY v.\"{order_column}\" {direction} LIMIT $2 OFFSET $3"
    ))
        .bind(id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| shape_mcp_version(value(&row, "record")))
        .collect())
}

async fn collection_mcp(pool: &PgPool, uri: &axum::http::Uri, headers: &HeaderMap) -> Response {
    let status = query(uri, "status").unwrap_or_else(|| "published".to_owned());
    if !matches!(status.as_str(), "draft" | "published" | "archived") {
        return err(StatusCode::BAD_REQUEST, "Invalid status", headers);
    }
    let author_id = query(uri, "authorId");
    let author_filter_present = author_id.is_some();
    let metadata = match query(uri, "metadata") {
        Some(metadata) => match serde_json::from_str::<Value>(&metadata) {
            Ok(metadata) if metadata.is_object() => Some(metadata),
            _ => return err(StatusCode::BAD_REQUEST, "Invalid metadata filter", headers),
        },
        None => None,
    };
    if !valid_bracketed_order(uri, &["createdAt", "updatedAt"]) {
        return err(
            StatusCode::BAD_REQUEST,
            "Invalid orderBy parameter",
            headers,
        );
    }
    let (order_column, direction) = collection_order(uri);
    let (page, per_page) = match super::parse_page_params(uri.query(), 100) {
        Ok((page, per_page)) if per_page <= 1000 => (page as i64, per_page as i64),
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "Invalid pagination parameters",
                headers,
            );
        }
    };
    let sql = format!(
        "SELECT to_jsonb(c)||jsonb_build_object('createdAtZ',c.\"createdAtZ\",'updatedAtZ',c.\"updatedAtZ\") AS parent,to_jsonb(v) AS version FROM scarlett_mcp_clients c LEFT JOIN scarlett_mcp_client_versions v ON v.id=CASE WHEN $1='draft' THEN (SELECT x.id FROM scarlett_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1) ELSE COALESCE(c.\"activeVersionId\",(SELECT x.id FROM scarlett_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) END WHERE c.status=$1 AND (NOT $2::boolean OR c.\"authorId\"=$3) AND ($4::jsonb IS NULL OR c.metadata @> $4) ORDER BY c.\"{order_column}\" {direction} OFFSET $5 LIMIT $6"
    );
    let rows = match sqlx::query(&sql)
        .bind(&status)
        .bind(author_filter_present)
        .bind(author_id.as_deref())
        .bind(metadata.as_ref())
        .bind(page.saturating_mul(per_page))
        .bind(per_page)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let total = match sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_mcp_clients WHERE status=$1 AND (NOT $2::boolean OR \"authorId\"=$3) AND ($4::jsonb IS NULL OR metadata @> $4)",
    )
    .bind(&status)
    .bind(author_filter_present)
    .bind(author_id.as_deref())
    .bind(metadata.as_ref())
    .fetch_one(pool)
    .await
    {
        Ok(total) => total,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let clients = rows
        .into_iter()
        .map(|row| {
            let mut parent = value(&row, "parent");
            let version = value(&row, "version");
            merge(&mut parent, &version, &["name", "description", "servers"]);
            strip_nulls(&mut parent, &["metadata", "description"]);
            shape_mcp_client(parent)
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"mcpClients":clients,"total":total,"page":page,"perPage":per_page,"hasMore":page.saturating_add(1).saturating_mul(per_page)<total}),
        headers,
    )
}

async fn create_mcp(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match read_body(request, headers).await {
        Ok(value) if valid_client_body(&value, true) => value,
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let name = config.get("name").and_then(Value::as_str);
    let servers = config.get("servers");
    let issues = [
        name.is_none()
            .then(|| field_issue("name", "string", config.get("name"))),
        (!servers.is_some_and(Value::is_object)).then(|| field_issue("servers", "record", servers)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let Some(name) = name else {
        return invalid_request_body(
            headers,
            vec![field_issue("name", "string", config.get("name"))],
        );
    };
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive MCP client ID from name",
            headers,
        );
    }
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_mcp_clients WHERE id=$1)",
    )
    .bind(&id)
    .fetch_one(pool)
    .await
    {
        Ok(value) => value,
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
            format!("MCP client with id {id} already exists"),
            headers,
        );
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
    let parent = sqlx::query("INSERT INTO scarlett_mcp_clients (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\") VALUES ($1,'draft',$2,$3,now(),now(),now(),now()) ON CONFLICT (id) DO NOTHING RETURNING id")
        .bind(&id)
        .bind(config.get("authorId").and_then(Value::as_str))
        .bind(config.get("metadata").cloned())
        .fetch_optional(&mut *transaction)
        .await;
    let inserted = match parent {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !inserted {
        let _ = transaction.rollback().await;
        return err(
            StatusCode::CONFLICT,
            format!("MCP client with id {id} already exists"),
            headers,
        );
    }
    let changed = json!(["name", "description", "servers"]);
    match create_mcp_version_in(
        &mut transaction,
        &id,
        &config,
        changed,
        Some("Initial version"),
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored MCP client with id {id} not found"),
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
    }
    if transaction.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match resolved_mcp(pool, &id, "draft").await {
        Ok(Some(client)) => native_json(StatusCode::OK, client, headers),
        Ok(None) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn update_mcp(pool: &PgPool, id: &str, request: Request, headers: &HeaderMap) -> Response {
    let changes = match read_body(request, headers).await {
        Ok(value) if valid_client_body(&value, false) => value,
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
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
    let locked = sqlx::query_scalar::<_, String>(
        "SELECT id FROM scarlett_mcp_clients WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await;
    match locked {
        Ok(Some(_)) => {}
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored MCP client with id {id} not found"),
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
    }
    let Some(current) = (match resolved_mcp_in(&mut transaction, id, "draft").await {
        Ok(value) => value,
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
            format!("Stored MCP client with id {id} not found"),
            headers,
        );
    };
    let mut config = obj();
    for field in ["name", "description", "servers"] {
        if let Some(value) = current.get(field) {
            config[field] = value.clone();
        }
    }
    let mut changed_fields = Vec::new();
    for field in ["name", "description", "servers"] {
        if let Some(value) = changes.get(field) {
            if config.get(field) != Some(value) {
                changed_fields.push(field);
            }
            config[field] = value.clone();
        }
    }
    let resolved_metadata = resolve_metadata_patch(&current, &changes);
    if !changed_fields.is_empty() {
        let changed = serde_json::to_value(&changed_fields).unwrap_or_else(|_| json!([]));
        match create_mcp_version_in(
            &mut transaction,
            id,
            &config,
            changed,
            Some("Auto-saved after edit"),
        )
        .await
        {
            Ok(Some(_)) => {}
            Ok(None) => {
                return err(
                    StatusCode::NOT_FOUND,
                    format!("Stored MCP client with id {id} not found"),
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
        }
    }
    if sqlx::query("UPDATE scarlett_mcp_clients SET \"authorId\"=COALESCE($2,\"authorId\"),metadata=COALESCE($3,metadata),\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1")
        .bind(id)
        .bind(changes.get("authorId").and_then(Value::as_str))
        .bind(resolved_metadata.as_ref())
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", headers);
    }
    if transaction.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match resolved_mcp(pool, id, "draft").await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        Ok(None) => err(
            StatusCode::NOT_FOUND,
            format!("Stored MCP client with id {id} not found"),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn delete_mcp(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let result: Result<bool, sqlx::Error> = async {
        let mut transaction = pool.begin().await?;
        let parent = sqlx::query_scalar::<_, String>(
            "SELECT id FROM scarlett_mcp_clients WHERE id=$1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?;
        if parent.is_none() {
            transaction.rollback().await?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        let deleted = sqlx::query("DELETE FROM scarlett_mcp_clients WHERE id=$1")
            .bind(id)
            .execute(&mut *transaction)
            .await?
            .rows_affected()
            > 0;
        if !deleted {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }
    .await;
    match result {
        Ok(true) => native_json(
            StatusCode::OK,
            json!({"success":true,"message":format!("MCP client {id} deleted successfully")}),
            headers,
        ),
        Ok(false) => err(
            StatusCode::NOT_FOUND,
            format!("Stored MCP client with id {id} not found"),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn mcp_versions(
    pool: &PgPool,
    id: &str,
    segments: &[&str],
    method: Method,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    if segments.len() == 3
        && segments[1] == "versions"
        && segments[2] == "compare"
        && method == Method::GET
        && let Some(body) =
            crate::units::factory_scarlett_api_stored_resources::compare_query_validation(
                request.uri().query(),
            )
    {
        return native_json(StatusCode::BAD_REQUEST, body, headers);
    }
    match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_mcp_clients WHERE id=$1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored MCP client with id {id} not found"),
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
    }
    if segments.len() == 2 && segments[1] == "versions" && method == Method::GET {
        let uri = request.uri().clone();
        if !valid_bracketed_order(&uri, &["versionNumber", "createdAt"]) {
            return err(
                StatusCode::BAD_REQUEST,
                "Invalid orderBy parameter",
                headers,
            );
        }
        let (page, per_page) = match super::parse_page_params(uri.query(), 20) {
            Ok((page, per_page)) if per_page <= 100 => {
                match (i64::try_from(page), i64::try_from(per_page)) {
                    (Ok(page), Ok(per_page)) => (page, per_page),
                    _ => {
                        return err(
                            StatusCode::BAD_REQUEST,
                            "Invalid pagination parameters",
                            headers,
                        );
                    }
                }
            }
            _ => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "Invalid pagination parameters",
                    headers,
                );
            }
        };
        let offset = page.checked_mul(per_page).unwrap_or(i64::MAX - per_page);
        let total = match sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        {
            Ok(total) => total,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let (order_column, direction) = version_collection_order(&uri);
        let page_values =
            match list_versions_mcp(pool, id, order_column, direction, per_page, offset).await {
                Ok(values) => values,
                Err(_) => {
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            };
        return native_json(
            StatusCode::OK,
            json!({"versions":page_values,"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}),
            headers,
        );
    }
    if segments.len() == 3
        && segments[1] == "versions"
        && segments[2] == "compare"
        && method == Method::GET
    {
        let uri = request.uri();
        let (Some(from), Some(to)) = (query(uri, "from"), query(uri, "to")) else {
            return err(
                StatusCode::BAD_REQUEST,
                "Missing required query parameters: from and to",
                headers,
            );
        };
        let versions = match list_versions_mcp(pool, id, "versionNumber", "DESC", i64::MAX, 0).await
        {
            Ok(values) => values,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let find = |key: &str| {
            versions.iter().find(|version| {
                version.get("id").and_then(Value::as_str) == Some(key)
                    || version
                        .get("versionNumber")
                        .and_then(Value::as_i64)
                        .is_some_and(|number| format!("v{number}") == key)
            })
        };
        let (Some(a), Some(b)) = (find(&from), find(&to)) else {
            return err(StatusCode::NOT_FOUND, "Version not found", headers);
        };
        let mut diffs = Vec::new();
        for field in ["name", "description", "servers"] {
            if a.get(field) != b.get(field) {
                diffs.push(json!({"field":field,"previousValue":a.get(field).cloned().unwrap_or(Value::Null),"currentValue":b.get(field).cloned().unwrap_or(Value::Null)}));
            }
        }
        return native_json(
            StatusCode::OK,
            json!({"fromVersion":a,"toVersion":b,"diffs":diffs}),
            headers,
        );
    }
    if segments.len() == 2 && segments[1] == "versions" && method == Method::POST {
        let config = match resolved_mcp(pool, id, "published").await {
            Ok(Some(value)) => value,
            Ok(None) => {
                return err(
                    StatusCode::NOT_FOUND,
                    format!("Stored MCP client with id {id} not found"),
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
        let b = match read_body(request, headers).await {
            Ok(value) if valid_change_message_body(&value) => value,
            Ok(_) => return invalid_body(headers),
            Err(response) => return response,
        };
        let previous = match latest_mcp_version(pool, id).await {
            Ok(version) => version,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let changed_fields = previous
            .as_ref()
            .map(|previous| {
                ["name", "description", "servers"]
                    .into_iter()
                    .filter(|field| previous.get(*field) != config.get(*field))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let version = match create_mcp_version(
            pool,
            id,
            &config,
            json!(changed_fields),
            b.get("changeMessage").and_then(Value::as_str),
        )
        .await
        {
            Ok(Some(value)) => value,
            Ok(None) => {
                return err(
                    StatusCode::NOT_FOUND,
                    format!("Stored MCP client with id {id} not found"),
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
        return native_json(StatusCode::OK, shape_mcp_version(version), headers);
    }
    if segments.len() == 3 && segments[1] == "versions" && method == Method::DELETE {
        enum DeleteVersionOutcome {
            ParentMissing,
            VersionMissing,
            Active,
            Deleted(Value),
        }

        let version_id = segments[2];
        let result: Result<DeleteVersionOutcome, sqlx::Error> = async {
            let mut transaction = pool.begin().await?;
            let parent = sqlx::query_scalar::<_, String>(
                "SELECT id FROM scarlett_mcp_clients WHERE id=$1 FOR UPDATE",
            )
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?;
            if parent.is_none() {
                transaction.rollback().await?;
                return Ok(DeleteVersionOutcome::ParentMissing);
            }
            let version = sqlx::query(
                "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS record FROM scarlett_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",
            )
            .bind(id)
            .bind(version_id)
            .fetch_optional(&mut *transaction)
            .await?
            .map(|row| value(&row, "record"));
            let Some(version) = version else {
                transaction.rollback().await?;
                return Ok(DeleteVersionOutcome::VersionMissing);
            };
            let active = sqlx::query_scalar::<_, bool>(
                "SELECT COALESCE(\"activeVersionId\"=$2, false) FROM scarlett_mcp_clients WHERE id=$1",
            )
            .bind(id)
            .bind(version_id)
            .fetch_one(&mut *transaction)
            .await?;
            if active {
                transaction.rollback().await?;
                return Ok(DeleteVersionOutcome::Active);
            }
            sqlx::query(
                "DELETE FROM scarlett_mcp_client_versions WHERE \"mcpClientId\"=$1 AND id=$2",
            )
            .bind(id)
            .bind(version_id)
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
            Ok(DeleteVersionOutcome::Deleted(version))
        }
        .await;
        return match result {
            Ok(DeleteVersionOutcome::Deleted(version)) => native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} deleted successfully",version.get("versionNumber").and_then(Value::as_i64).unwrap_or_default())}),
                headers,
            ),
            Ok(DeleteVersionOutcome::Active) => err(
                StatusCode::BAD_REQUEST,
                "Cannot delete the active version. Activate a different version first.",
                headers,
            ),
            Ok(DeleteVersionOutcome::ParentMissing) => err(
                StatusCode::NOT_FOUND,
                format!("Stored MCP client with id {id} not found"),
                headers,
            ),
            Ok(DeleteVersionOutcome::VersionMissing) => err(
                StatusCode::NOT_FOUND,
                format!("Version with id {version_id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if segments.len() == 4
        && segments[1] == "versions"
        && matches!(segments[3], "activate" | "restore")
        && method == Method::POST
    {
        let version_id = segments[2];
        if segments[3] == "activate" {
            let activation: Result<Option<Value>, sqlx::Error> = async {
                let mut transaction = pool.begin().await?;
                sqlx::query_scalar::<_, String>(
                    "SELECT id FROM scarlett_mcp_clients WHERE id=$1 FOR UPDATE",
                )
                .bind(id)
                .fetch_optional(&mut *transaction)
                .await?
                .ok_or(sqlx::Error::RowNotFound)?;
                let version = sqlx::query(
                    "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS record FROM scarlett_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",
                )
                .bind(id)
                .bind(version_id)
                .fetch_optional(&mut *transaction)
                .await?
                .map(|row| value(&row, "record"));
                let Some(version) = version else {
                    transaction.rollback().await?;
                    return Ok(None);
                };
                sqlx::query("UPDATE scarlett_mcp_clients SET status='published',\"activeVersionId\"=$2,\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1")
                    .bind(id)
                    .bind(version_id)
                    .execute(&mut *transaction)
                    .await?;
                transaction.commit().await?;
                Ok(Some(version))
            }
            .await;
            let version = match activation {
                Ok(Some(version)) => version,
                Ok(None) => {
                    return err(
                        StatusCode::NOT_FOUND,
                        format!("Version with id {version_id} not found for MCP client {id}"),
                        headers,
                    );
                }
                Err(sqlx::Error::RowNotFound) => {
                    return err(
                        StatusCode::NOT_FOUND,
                        format!("Stored MCP client with id {id} not found"),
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
            return native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} is now active",version.get("versionNumber").and_then(Value::as_i64).unwrap_or_default()),"activeVersionId":version_id}),
                headers,
            );
        }
        let Some(version)= (match version_record(pool,"SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS record FROM scarlett_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",id,version_id).await { Ok(value)=>value,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers) }) else { return err(StatusCode::NOT_FOUND,format!("Version with id {version_id} not found for MCP client {id}"),headers); };
        let mut config = obj();
        for field in ["name", "description", "servers"] {
            if let Some(value) = version.get(field) {
                config[field] = value.clone();
            }
        }
        let latest = match latest_mcp_version(pool, id).await {
            Ok(value) => value,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let changed = latest
            .as_ref()
            .map(|latest| {
                ["name", "description", "servers"]
                    .into_iter()
                    .filter(|field| latest.get(*field) != config.get(*field))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let message = format!(
            "Restored from version {}",
            version
                .get("versionNumber")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        );
        let changed = serde_json::to_value(changed).unwrap_or_else(|_| json!([]));
        return match create_mcp_version(pool, id, &config, changed, Some(&message)).await {
            Ok(Some(value)) => native_json(StatusCode::OK, shape_mcp_version(value), headers),
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Stored MCP client with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if segments.len() == 3 && segments[1] == "versions" && method == Method::GET {
        return match version_record(pool,"SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS record FROM scarlett_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",id,segments[2]).await { Ok(Some(value))=>native_json(StatusCode::OK,shape_mcp_version(value),headers),Ok(None)=>err(StatusCode::NOT_FOUND,format!("Version with id {} not found",segments[2]),headers),Err(_)=>err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers) };
    }
    err(StatusCode::NOT_FOUND, "Not Found", headers)
}

pub(super) async fn mcp(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/mcp-clients").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_mcp(pool, request.uri(), headers).await,
            Method::POST => create_mcp(pool, request, headers).await,
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let segments = tail.trim_start_matches('/').split('/').collect::<Vec<_>>();
    if segments.first() == Some(&"") {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    let id = segments[0];
    if segments.len() > 1 && segments[1] == "versions" {
        return mcp_versions(pool, id, &segments, method, request, headers).await;
    }
    if segments.len() != 1 {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => {
            let status = match resolved_status_query(request.uri()) {
                Ok(status) => status,
                Err(_) => return err(StatusCode::BAD_REQUEST, "Invalid enum value", headers),
            };
            match resolved_mcp(pool, id, &status).await {
                Ok(Some(value)) => native_json(StatusCode::OK, shape_mcp_client(value), headers),
                Ok(None) => err(
                    StatusCode::NOT_FOUND,
                    format!("Stored MCP client with id {id} not found"),
                    headers,
                ),
                Err(_) => err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                ),
            }
        }
        Method::PATCH => update_mcp(pool, id, request, headers).await,
        Method::DELETE => delete_mcp(pool, id, headers).await,
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
    }
}
