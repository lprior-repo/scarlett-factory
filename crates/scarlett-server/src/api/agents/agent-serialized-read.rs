use axum::http::{Extensions, Uri};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use super::{ProjectReads, browser, registry};
use crate::units::{
    request_auth::RequestAuth, responses::compose,
    contract::agent_api::stored_scope::StoredScope,
};

pub(super) async fn project(
    storage: &ProjectReads,
    scope: &StoredScope,
    id: &str,
    mut agent: Value,
    extensions: &Extensions,
    uri: &Uri,
    auth: Option<&RequestAuth>,
) -> Result<Value, sqlx::Error> {
    let workspace = workspace(storage, scope, &agent["workspace"], auth).await?;
    let skills = skills(&storage.pool, scope, &agent["skills"]).await?;
    let mut result = json!({
        "name": agent["name"], "tools": tools(&agent["tools"]),
        "agents": agents(&agent["agents"]), "workflows": workflows(&agent["workflows"]),
        "skills": skills, "workspaceTools": workspace.as_ref().map(|(_, tools)| tools.as_slice()).unwrap_or_default(),
        "browserTools": [], "hasBrowser": false,
        "inputProcessors": processors(id, &agent["inputProcessors"], "input"),
        "outputProcessors": processors(id, &agent["outputProcessors"], "output"),
        "supportsMemory": agent["memory"].is_object(),
        "defaultOptions": defaults(&agent["defaultOptions"]),
        "defaultGenerateOptionsLegacy": {}, "defaultStreamOptionsLegacy": {},
    });
    let mut browser_tools = json!({"tools": {}});
    if browser::enabled(&agent["browser"]) && extensions.get::<std::sync::Arc<browser::Runtime>>().is_some() {
        browser::add_stored_tools(&mut browser_tools);
    } else {
        browser::add_tools(extensions, id, &mut browser_tools);
    }
    if let Some(descriptors) = browser_tools["tools"]
        .as_object()
        .filter(|tools| !tools.is_empty())
    {
        result["browserTools"] = json!(descriptors.keys().collect::<Vec<_>>());
        result["hasBrowser"] = json!(true);
    }
    if let Some((id, _)) = workspace {
        result["workspaceId"] = json!(id);
    }
    if let Some(list) = agent["modelList"].as_array() {
        result["modelList"] = Value::Array(list.iter().filter_map(model_entry).collect());
        result["modelListEditable"] = json!(true);
    }
    if agent["modelId"].is_string() {
        result["modelVersion"] = agent["modelList"]
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|entry| {
                        entry["model"]["modelId"] == agent["modelId"]
                            && entry["model"]["provider"] == agent["provider"]
                    })
                    .and_then(|entry| entry["model"]["modelVersion"].as_str())
            })
            .map_or_else(|| json!("v2"), |version| json!(version));
    }
    if let Some(schema) = agent
        .get("requestContextSchema")
        .filter(|schema| schema.is_object())
    {
        result["requestContextSchema"] = json!(schema.to_string());
    }
    let instructions = compose::resolve(
        &storage.pool,
        &mut agent["instructions"],
        compose::Inputs {
            scope: compose::scope(extensions),
            organization: scope.org_id(),
            project: scope.project_key(),
            body: None,
            query: uri.query(),
        },
    )
    .await;
    if let Err(error) = instructions {
        tracing::warn!(%error, "stored agent instructions could not be resolved");
    } else if agent["instructions"].is_string() {
        result["instructions"] = agent["instructions"].take();
    }
    result["hasDraft"] = json!(matches!(
        (agent["resolvedVersionId"].as_str(), agent["activeVersionId"].as_str()),
        (Some(resolved), Some(active)) if resolved != active
    ));
    for field in [
        "description",
        "metadata",
        "provider",
        "modelId",
        "source",
        "status",
        "activeVersionId",
        "editor",
    ] {
        if !agent[field].is_null() {
            result[field] = agent[field].take();
        }
    }
    Ok(result)
}

fn model_entry(entry: &Value) -> Option<Value> {
    let model = &entry["model"];
    Some(json!({
        "id": entry["id"].as_str()?, "enabled": entry["enabled"].as_bool()?,
        "maxRetries": entry["maxRetries"].as_number()?,
        "model": {"provider": model["provider"].as_str()?, "modelId": model["modelId"].as_str()?,
                  "modelVersion": model["modelVersion"].as_str().unwrap_or("v2")},
    }))
}

fn assigned(config: &Value) -> impl Iterator<Item = (&str, &Value)> {
    config
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| (key.as_str(), value))
        .chain(
            config
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| Some((entry.as_str()?, &Value::Null))),
        )
}

fn fields(value: &Value, keys: &[&str], valid: fn(&Value) -> bool) -> Map<String, Value> {
    keys.iter()
        .filter_map(|&key| {
            Some((
                key.to_owned(),
                value.get(key).filter(|value| valid(value))?.clone(),
            ))
        })
        .collect()
}

fn tools(config: &Value) -> Map<String, Value> {
    assigned(config)
        .map(|(key, entry)| {
            let id = entry["id"].as_str().unwrap_or(key);
            let native = registry()["tools"]
                .get(id)
                .or_else(|| registry()["toolDetails"].get(id));
            let tool = native.unwrap_or(&Value::Null);
            let mut details = fields(
                tool,
                &[
                    "id",
                    "title",
                    "description",
                    "inputSchema",
                    "outputSchema",
                    "requestContextSchema",
                ],
                |value| value.is_string() || value.is_object() || value.is_array(),
            );
            if native.is_none() {
                details.insert("id".into(), json!(id));
            }
            if let Some(description) = entry["description"]
                .as_str()
                .filter(|description| !description.is_empty())
            {
                details.insert("description".into(), json!(description));
            }
            if let Some(required) = tool["requireApproval"].as_bool() {
                details.insert("requireApproval".into(), json!(required));
            }
            (key.to_owned(), Value::Object(details))
        })
        .collect()
}

fn agents(config: &Value) -> Map<String, Value> {
    assigned(config)
        .filter_map(|(key, entry)| {
            let id = entry["id"].as_str().unwrap_or(key);
            let agent = registry()["agents"].get(id)?;
            Some((key.to_owned(), json!({"id": id, "name": agent["name"]})))
        })
        .collect()
}

#[test]
fn workflow_descriptors_include_only_the_assigned_processor() {
    let descriptors = workflows(&json!({"review":{"id":"code-agent-input-processor"}}));
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors["review"]["name"], "code-agent-input-processor");
    assert!(descriptors["review"]["steps"].as_object().is_some_and(|steps| !steps.is_empty()));
}

fn workflows(config: &Value) -> Map<String, Value> {
    let catalog = crate::units::workflows::workflow_map();
    assigned(config)
        .filter_map(|(key, entry)| {
            let id = entry["id"].as_str().unwrap_or(key);
            let workflow = catalog.get(id)?;
            let steps = workflow["steps"]
                .as_object()?
                .iter()
                .map(|(key, step)| {
                    (
                        key.clone(),
                        Value::Object(fields(step, &["id", "description"], Value::is_string)),
                    )
                })
                .collect::<Map<_, _>>();
            Some((
                key.to_owned(),
                json!({"name": workflow["name"], "steps": steps}),
            ))
        })
        .collect()
}

fn processors(id: &str, config: &Value, phase: &str) -> Vec<Value> {
    if config["steps"].as_array().is_none_or(Vec::is_empty) {
        return Vec::new();
    }
    vec![json!({"id": format!("{id}-{phase}-processor"), "name": "Workflow"})]
}

fn defaults(config: &Value) -> Map<String, Value> {
    let mut result = fields(
        config,
        &[
            "savePerStep",
            "returnScorerData",
            "requireToolApproval",
            "autoResumeSuspendedTools",
            "eagerToolExecution",
            "includeRawChunks",
        ],
        Value::is_boolean,
    );
    result.extend(fields(
        config,
        &["maxSteps", "maxProcessorRetries"],
        Value::is_number,
    ));
    result.extend(fields(config, &["runId"], Value::is_string));
    result.extend(fields(config, &["activeTools"], string_array));
    if config["modelSettings"].is_object() {
        let mut model = fields(
            &config["modelSettings"],
            &[
                "temperature",
                "maxTokens",
                "topP",
                "topK",
                "frequencyPenalty",
                "presencePenalty",
                "seed",
                "maxRetries",
            ],
            Value::is_number,
        );
        model.extend(fields(
            &config["modelSettings"],
            &["stopSequences"],
            string_array,
        ));
        result.insert("modelSettings".into(), Value::Object(model));
    }
    let choice = &config["toolChoice"];
    if matches!(choice.as_str(), Some("auto" | "none" | "required")) {
        result.insert("toolChoice".into(), choice.clone());
    } else if choice["type"] == "tool"
        && let Some(name) = choice["toolName"].as_str()
    {
        result.insert(
            "toolChoice".into(),
            json!({"type":"tool", "toolName": name}),
        );
    }
    let concurrency = &config["toolCallConcurrency"];
    if concurrency.is_number() {
        result.insert("toolCallConcurrency".into(), concurrency.clone());
    } else if concurrency.is_object() {
        let mut options = fields(concurrency, &["limit"], Value::is_number);
        if matches!(
            concurrency["strategy"].as_str(),
            Some("available" | "called")
        ) {
            options.insert("strategy".into(), concurrency["strategy"].clone());
        }
        result.insert("toolCallConcurrency".into(), Value::Object(options));
    }
    result
}

fn string_array(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(Value::is_string))
}

async fn skills(
    pool: &PgPool,
    scope: &StoredScope,
    config: &Value,
) -> Result<Vec<Value>, sqlx::Error> {
    if config.as_object().is_none_or(Map::is_empty) {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"
        SELECT jsonb_strip_nulls(jsonb_build_object('name',v.name,'path',v.name,
            'description',coalesce(a.config->>'description',v.description),'license',v.license))
        FROM jsonb_each($1::jsonb) AS a(id,config)
        JOIN scarlett_skills s ON s.id=a.id AND s.org_id=$3 AND s.project_id=$4::uuid
        JOIN scarlett_skill_versions v ON v.org_id=s.org_id AND v.project_id=s.project_id
            AND v."skillId"=s.id AND v.id=coalesce(
            nullif(a.config->>'pin',''),
            CASE WHEN a.config->>'strategy'='latest' THEN coalesce(s."activeVersionId",
                (SELECT newest.id FROM scarlett_skill_versions newest WHERE newest.org_id=s.org_id
                    AND newest.project_id=s.project_id AND newest."skillId"=s.id
                 ORDER BY newest."versionNumber" DESC LIMIT 1)) END)
        WHERE v.tree->'entries' ? 'SKILL.md'
            AND (s."authorId" IS NULL OR s."authorId"=$2 OR s.visibility='public')
        ORDER BY v.name,s.id"#,
    )
    .bind(config)
    .bind(scope.user_id())
    .bind(scope.org_id())
    .bind(scope.project_key())
    .fetch_all(pool)
    .await
}

async fn workspace(
    storage: &ProjectReads,
    scope: &StoredScope,
    reference: &Value,
    auth: Option<&RequestAuth>,
) -> Result<Option<(String, Vec<String>)>, sqlx::Error> {
    if reference["type"] == "inline" && reference["config"].is_object() {
        let mut config = reference["config"].clone();
        config.sort_all_objects();
        let hash = format!("{:x}", Sha256::digest(config.to_string().as_bytes()));
        return Ok(Some((
            format!("inline-{}", &hash[..12]),
            workspace_tools(&config),
        )));
    }
    let Some(id) = reference["workspaceId"]
        .as_str()
        .filter(|_| reference["type"] == "id")
    else {
        return Ok(None);
    };
    let config: Option<Value> = sqlx::query_scalar(r#"SELECT to_jsonb(v) FROM scarlett_workspaces w
        JOIN scarlett_workspace_versions v ON v.org_id=w.org_id AND v.project_id=w.project_id
            AND v."workspaceId"=w.id AND v.id=coalesce(w."activeVersionId",
            (SELECT newest.id FROM scarlett_workspace_versions newest WHERE newest.org_id=w.org_id
                AND newest.project_id=w.project_id AND newest."workspaceId"=w.id
             ORDER BY newest."versionNumber" DESC LIMIT 1))
        WHERE w.id=$1 AND w.org_id=$3 AND w.project_id=$4::uuid AND (w."authorId" IS NULL OR w."authorId"=$2)"#)
        .bind(id).bind(scope.user_id()).bind(scope.org_id()).bind(scope.project_key()).fetch_optional(&storage.pool).await?;
    if let Some(config) = config {
        return Ok(Some((id.to_owned(), workspace_tools(&config))));
    }
    #[cfg(target_os = "linux")]
    if let Some(auth) = auth
        && let Ok(Some(())) =
            crate::units::workspaces::registrations::read_scoped(
                storage,
                auth,
                scope,
                id,
                |_| (),
            )
            .await
    {
        let native = registry()["agents"]["code-agent"]["workspaceTools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect();
        return Ok(Some((id.to_owned(), native)));
    }
    Ok(None)
}

fn workspace_tools(config: &Value) -> Vec<String> {
    let mut tools = Vec::new();
    let rules = &config["tools"];
    if rules["enabled"] == false {
        return tools;
    }
    let mut add = |names: &[&str]| {
        tools.extend(
            names
                .iter()
                .copied()
                .filter(|name| rules["tools"][*name]["enabled"] != false)
                .map(str::to_owned),
        );
    };
    if config["filesystem"]["provider"] == "local" {
        add(&[
            "scarlett_workspace_read_file",
            "scarlett_workspace_list_files",
            "scarlett_workspace_file_stat",
            "scarlett_workspace_grep",
        ]);
        if config["filesystem"]["config"]["readOnly"] != true {
            add(&[
                "scarlett_workspace_write_file",
                "scarlett_workspace_edit_file",
                "scarlett_workspace_delete",
                "scarlett_workspace_mkdir",
            ]);
        }
    }
    if config["search"]["bm25"].is_object() || config["search"]["bm25"] == true {
        add(&["scarlett_workspace_search"]);
        if config["filesystem"]["config"]["readOnly"] != true {
            add(&["scarlett_workspace_index"]);
        }
    }
    tools
}
