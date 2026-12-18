use super::*;
async fn resolved_workspace(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row=sqlx::query("SELECT to_jsonb(w) AS parent,to_jsonb(v) AS version FROM mastra_workspaces w LEFT JOIN mastra_workspace_versions v ON v.id=COALESCE(w.\"activeVersionId\",(SELECT x.id FROM mastra_workspace_versions x WHERE x.\"workspaceId\"=w.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE w.id=$1").bind(id).fetch_optional(pool).await?;
    Ok(row.map(|row| {
        let mut parent = value(&row, "parent");
        let version = value(&row, "version");
        merge(
            &mut parent,
            &version,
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
        copy_nullable(&mut parent, &version, "description");
        set_resolved_version_id(&mut parent, &version);
        strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
        strip_nulls(&mut parent, &["metadata"]);
        if parent.get("autoSync").is_none_or(Value::is_null) {
            parent["autoSync"] = json!(false);
        }
        parent
    }))
}

async fn latest_workspace_version(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(v) AS record FROM mastra_workspace_versions v WHERE v.\"workspaceId\"=$1 ORDER BY v.\"versionNumber\" DESC LIMIT 1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|row| value(&row, "record")))
}

async fn create_workspace_version(
    pool: &PgPool,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let row = sqlx::query(r#"INSERT INTO mastra_workspace_versions
        (id,"workspaceId","versionNumber",name,description,filesystem,sandbox,mounts,
         search,skills,tools,"autoSync","operationTimeout","changedFields","changeMessage","createdAt")
        VALUES (gen_random_uuid()::text,$1,
            COALESCE((SELECT MAX("versionNumber")+1 FROM mastra_workspace_versions WHERE "workspaceId"=$1),1),
            COALESCE($2::jsonb->>'name',''),$2::jsonb->>'description',$2::jsonb->'filesystem',
            $2::jsonb->'sandbox',$2::jsonb->'mounts',$2::jsonb->'search',$2::jsonb->'skills',
            $2::jsonb->'tools',COALESCE(($2::jsonb->>'autoSync')::boolean,false),
            ($2::jsonb->>'operationTimeout')::integer,$3,$4,now())
        RETURNING to_jsonb(mastra_workspace_versions.*) AS record"#)
        .bind(id).bind(config).bind(changed).bind(message).fetch_one(pool).await?;
    Ok(response_version(
        value(&row, "record"),
        &[
            "description",
            "filesystem",
            "sandbox",
            "mounts",
            "search",
            "skills",
            "tools",
            "autoSync",
            "operationTimeout",
            "changedFields",
            "changeMessage",
        ],
    ))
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
    let (page, per_page) = pagination(uri);
    let sql = format!(
        "SELECT to_jsonb(w) AS parent,to_jsonb(v) AS version FROM mastra_workspaces w LEFT JOIN mastra_workspace_versions v ON v.id=COALESCE(w.\"activeVersionId\",(SELECT x.id FROM mastra_workspace_versions x WHERE x.\"workspaceId\"=w.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE (NOT $1::boolean OR w.\"authorId\"=$2) AND ($3::jsonb IS NULL OR w.metadata @> $3) ORDER BY w.\"{order_column}\" {direction} OFFSET $4 LIMIT $5"
    );
    let rows = match sqlx::query(&sql)
        .bind(author_filter_present)
        .bind(author_id.as_deref())
        .bind(metadata.as_ref())
        .bind(page * per_page)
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
    let total = match sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mastra_workspaces WHERE (NOT $1::boolean OR \"authorId\"=$2) AND ($3::jsonb IS NULL OR metadata @> $3)")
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
    let workspaces = rows
        .into_iter()
        .map(|row| {
            let mut parent = value(&row, "parent");
            let version = value(&row, "version");
            merge(
                &mut parent,
                &version,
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
            strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
            strip_nulls(
                &mut parent,
                &[
                    "activeVersionId",
                    "authorId",
                    "metadata",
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
            if parent.get("autoSync").is_none_or(Value::is_null) {
                parent["autoSync"] = json!(false);
            }
            parent["runtimeRegistered"] = json!(false);
            parent
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"workspaces":workspaces,"total":total,"page":page,"perPage":per_page,"hasMore":(page+1)*per_page<total}),
        headers,
    )
}

async fn create_workspace(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match read_body(request, headers).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let Some(name) = config.get("name").and_then(Value::as_str) else {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive workspace ID from name",
            headers,
        );
    }
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workspaces WHERE id=$1)",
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
    if sqlx::query("INSERT INTO mastra_workspaces (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\") VALUES ($1,'draft',$2,$3,now(),now())").bind(&id).bind(author_id).bind(config.get("metadata")).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    if create_workspace_version(
        pool,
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
    match resolved_workspace(pool, &id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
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
    let Some(current) = (match resolved_workspace(pool, id).await {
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
    let fields = [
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
    let latest = match latest_workspace_version(pool, id).await {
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
    for field in fields {
        if let Some(v) = base.get(field) {
            config[field] = v.clone();
        }
    }
    let resolved_metadata = changes.get("metadata").map(|patch| {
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
    });
    let mut changed = Vec::new();
    for field in fields {
        if let Some(v) = changes.get(field) {
            if config.get(field) != Some(v) {
                changed.push(field)
            }
            config[field] = v.clone();
        }
    }
    if !changed.is_empty() {
        let msg = format!("Updated {}", changed.join(", "));
        if create_workspace_version(
            pool,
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
    if sqlx::query("UPDATE mastra_workspaces SET metadata=COALESCE($2,metadata),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(resolved_metadata.as_ref()).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    match resolved_workspace(pool, id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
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
    }
}

async fn delete_workspace(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workspaces WHERE id=$1)",
    )
    .bind(id)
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
    if !exists {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        );
    }
    let result = async {
        sqlx::query("DELETE FROM mastra_workspace_versions WHERE \"workspaceId\"=$1")
            .bind(id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM mastra_workspaces WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
    }
    .await;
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
            Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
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
