use super::*;
const DEFAULT_WORKING_MEMORY_TEMPLATE: &str = "# User Information\n- **First Name**: \n- **Last Name**: \n- **Location**: \n- **Occupation**: \n- **Interests**: \n- **Goals**: \n- **Events**: \n- **Facts**: \n- **Projects**:";

fn empty_working_memory_from_schema(schema: &Value) -> Value {
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return json!({});
    }
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return json!({});
    };
    let mut empty = serde_json::Map::with_capacity(properties.len());
    for (key, property) in properties {
        let value = if let Some(default) = property.get("default") {
            default.clone()
        } else {
            match property.get("type").and_then(Value::as_str) {
                Some("object") => empty_working_memory_from_schema(property),
                Some("string") => json!(""),
                Some("array") => json!([]),
                Some("number" | "integer") => json!(0),
                Some("boolean") => json!(false),
                _ => Value::Null,
            }
        };
        empty.insert(key.clone(), value);
    }
    Value::Object(empty)
}

fn working_memory_template(config: Option<&Value>) -> Result<Option<Value>, ()> {
    let working_memory = config.and_then(|config| config.get("workingMemory"));
    if working_memory
        .and_then(|config| config.get("enabled"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Ok(None);
    }
    if let Some(schema) = working_memory.and_then(|config| config.get("schema")) {
        let schema = match schema {
            Value::Object(_) => Cow::Borrowed(schema),
            Value::String(raw) => Cow::Owned(serde_json::from_str(raw).map_err(|_| ())?),
            _ => return Err(()),
        };
        if !scarlett_core::contracts::js_json::within_json_limits(&schema, 64, 100_000) {
            return Err(());
        }
        return Ok(Some(json!({
            "format":"json",
            "content":serde_json::to_string(&empty_working_memory_from_schema(&schema)).map_err(|_| ())?
        })));
    }
    let content = working_memory
        .and_then(|config| config.get("template"))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_WORKING_MEMORY_TEMPLATE)
        .trim();
    Ok(Some(json!({"format":"markdown","content":content})))
}

fn merge_working_memory(existing: Option<&Value>, patch: &Value) -> Value {
    let mut base = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(updates) = patch.as_object() {
        for (key, update) in updates {
            match update {
                Value::Null => {
                    base.remove(key);
                }
                Value::Object(_) => {
                    let merged = merge_working_memory(base.get(key), update);
                    base.insert(key.clone(), merged);
                }
                _ => {
                    base.insert(key.clone(), update.clone());
                }
            }
        }
    }
    Value::Object(base)
}

pub(super) async fn working_memory(
    pool: &PgPool,
    memory_scope: &MemoryScope,
    thread_id: Option<&str>,
    agent_id: Option<&str>,
    query: &[QueryPair],
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(agent_id) = agent_id else {
        return invalid_agent_id(headers);
    };
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let resource_id = value(query, "resourceId");
    let memory_config = match value(query, "memoryConfig") {
        Some(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(config)) => Some(Value::Object(config)),
            _ => return invalid_query_field(headers, "memoryConfig"),
        },
        None => None,
    };
    let working_memory_config = memory_config
        .as_ref()
        .and_then(|config| config.get("workingMemory"));
    if working_memory_config.is_some_and(|config| !config.is_object()) {
        return invalid_query_field(headers, "memoryConfig");
    }
    let enabled = working_memory_config
        .and_then(|config| config.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let memory_scope_name = working_memory_config
        .and_then(|config| config.get("scope"))
        .and_then(Value::as_str)
        .unwrap_or("resource");
    let template = match working_memory_template(memory_config.as_ref()) {
        Ok(template) => template,
        Err(()) => return invalid_query_field(headers, "memoryConfig"),
    };
    if thread_id.is_none() {
        if resource_id.is_none_or(str::is_empty) {
            return invalid_query_field(headers, "resourceId");
        }
        if memory_scope_name == "thread" {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"threadId is required for thread-scoped working memory"}),
                headers,
            );
        }
    }
    if !matches!(memory_scope_name, "thread" | "resource") {
        return invalid_query_field(headers, "memoryConfig");
    }
    let resource_scope = memory_scope_name == "resource";
    let state = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        r#"SELECT t."resourceId", CASE WHEN NOT $3 THEN NULL WHEN $4 THEN r."workingMemory" ELSE t.metadata->>'workingMemory' END
        FROM (SELECT 1) AS seed LEFT JOIN scarlett_threads t ON t.id=$1 AND t.org_id=$5 AND t.project_id=$6 LEFT JOIN scarlett_resources r ON $4 AND r.id=COALESCE($2,t."resourceId") AND r.org_id=$5 AND r.project_id=$6"#)
        .bind(thread_id).bind(resource_id).bind(enabled).bind(resource_scope).bind(memory_scope.org_id()).bind(memory_scope.project_id()).fetch_one(pool).await;
    let Ok((owner, content)) = state else {
        return storage_failure(headers);
    };
    if owner
        .as_deref()
        .zip(resource_id)
        .is_some_and(|(owner, id)| owner != id)
    {
        return resource_forbidden(headers);
    }
    native_json(
        StatusCode::OK,
        json!({"workingMemory":content,"source":if resource_scope {"resource"} else {"thread"},"workingMemoryTemplate":template,"threadExists":owner.is_some()}),
        headers,
    )
}
fn working_memory_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        let message = format!(
            "Invalid input: expected object, received {}",
            received(body)
        );
        return vec![issue("root", &message)];
    }
    let working_memory_issue =
        (!body.get("workingMemory").is_some_and(Value::is_string)).then(|| {
            let message = format!(
                "Invalid input: expected string, received {}",
                received_or_undefined(body.get("workingMemory"))
            );
            issue("workingMemory", &message)
        });
    working_memory_issue
        .into_iter()
        .chain(optional_string_issue(body, "resourceId"))
        .chain(optional_record_issue(body, "memoryConfig"))
        .chain(optional_string_issue(body, "mode"))
        .chain(unexpected_keys(
            body,
            &["workingMemory", "resourceId", "memoryConfig", "mode"],
        ))
        .collect()
}

pub(super) async fn update_working_memory(
    pool: &PgPool,
    memory_scope: &MemoryScope,
    thread_id: &str,
    agent_id: &str,
    query: &[QueryPair],
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let issues = working_memory_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let Some(working_memory) = json_string(body, "workingMemory") else {
        return invalid_request_body(
            headers,
            vec![issue(
                "workingMemory",
                "Invalid input: expected string, received undefined",
            )],
        );
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return storage_failure(headers),
    };
    let resource_id = match sqlx::query_scalar::<_, String>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#,
    )
    .bind(thread_id)
    .bind(memory_scope.org_id())
    .bind(memory_scope.project_id())
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(Some(resource_id)) => resource_id,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Thread not found"}),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    };
    if body
        .get("resourceId")
        .and_then(Value::as_str)
        .is_some_and(|scope| scope != resource_id)
        || value(query, "resourceId").is_some_and(|scope| scope != resource_id)
    {
        return resource_forbidden(headers);
    }
    let memory_config = body.get("memoryConfig");
    let working_memory_config = memory_config.and_then(|config| config.get("workingMemory"));
    if working_memory_config
        .and_then(|config| config.get("enabled"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Working memory is not enabled for this memory instance"}),
            headers,
        );
    }
    let memory_scope_name = working_memory_config
        .and_then(|config| config.get("scope"))
        .and_then(Value::as_str)
        .unwrap_or("resource");
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("replace");
    if !matches!(mode, "replace" | "merge") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid mode"}),
            headers,
        );
    }
    let schema = working_memory_config.and_then(|config| config.get("schema"));
    if !matches!(memory_scope_name, "thread" | "resource") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid working memory scope"}),
            headers,
        );
    }
    let patch = if mode == "merge" {
        if !schema.is_some_and(|schema| !schema.is_null()) || memory_scope_name != "resource" {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Working memory merge requires schema-based resource-scoped (JSON) working memory"}),
                headers,
            );
        }
        let Ok(patch) = serde_json::from_str::<Value>(working_memory) else {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Working memory merge requires a JSON object"}),
                headers,
            );
        };
        if !scarlett_core::contracts::js_json::within_json_limits(&patch, 64, 100_000) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Working memory patch exceeds nesting or size limit"}),
                headers,
            );
        }
        if !patch.is_object() {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Working memory merge requires a JSON object"}),
                headers,
            );
        }
        Some(patch)
    } else {
        None
    };
    let result = if memory_scope_name == "thread" {
        sqlx::query(
            "UPDATE scarlett_threads SET metadata=jsonb_set(COALESCE(NULLIF(metadata,'null'::jsonb), '{}'::jsonb), '{workingMemory}', to_jsonb($2::text), true), \"updatedAt\"=NOW(), \"updatedAtZ\"=NOW() WHERE id=$1 AND org_id=$3 AND project_id=$4",
        )
        .bind(thread_id)
        .bind(working_memory)
        .bind(memory_scope.org_id())
        .bind(memory_scope.project_id())
        .execute(&mut *transaction)
        .await
    } else {
        async {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(format!("scarlett-working-memory:{}:{}:{resource_id}",memory_scope.org_id(),memory_scope.project_id()))
                .execute(&mut *transaction)
                .await?;
            let updated = if let Some(patch) = patch {
                let existing = sqlx::query_scalar::<_,Option<String>>(r#"SELECT "workingMemory" FROM scarlett_resources WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#).bind(&resource_id).bind(memory_scope.org_id()).bind(memory_scope.project_id()).fetch_optional(&mut *transaction).await?.flatten();
                let current = existing.as_deref().and_then(|s|serde_json::from_str::<Value>(s).ok());
                if current.as_ref().is_some_and(|value| !scarlett_core::contracts::js_json::within_json_limits(value, 128, 100_000)) {
                    return Err(sqlx::Error::Protocol("stored working memory exceeds nesting or size limit".into()));
                }
                Cow::Owned(merge_working_memory(current.as_ref(), &patch).to_string())
            } else {Cow::Borrowed(working_memory)};
            sqlx::query(
                r#"INSERT INTO scarlett_resources (id, "workingMemory", metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ",org_id,project_id)
                   VALUES ($1,$2,'{}'::jsonb,NOW(),NOW(),NOW(),NOW(),$3,$4)
                   ON CONFLICT (id) DO UPDATE SET "workingMemory"=EXCLUDED."workingMemory","updatedAt"=NOW(),"updatedAtZ"=NOW()
                   WHERE scarlett_resources.org_id=EXCLUDED.org_id AND scarlett_resources.project_id=EXCLUDED.project_id"#,
            )
            .bind(&resource_id)
            .bind(updated.as_ref())
            .bind(memory_scope.org_id())
            .bind(memory_scope.project_id())
            .execute(&mut *transaction)
            .await
        }
        .await
    };
    match result {
        Ok(result) if result.rows_affected() == 0 => resource_forbidden(headers),
        Ok(_) => match transaction.commit().await {
            Ok(()) => native_json(StatusCode::OK, json!({"success":true}), headers),
            Err(_) => storage_failure(headers),
        },
        Err(_) => storage_failure(headers),
    }
}
