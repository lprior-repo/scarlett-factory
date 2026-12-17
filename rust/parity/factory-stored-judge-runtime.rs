use std::collections::{BTreeMap, HashSet};
use std::sync::{LazyLock, Mutex};

use axum::http::StatusCode;
use factory_turn::{models_dev, provider_endpoint};
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use sqlx::PgPool;

const ENABLE_ENV: &str = "MASTRA_STORED_JUDGE_RUNTIME";
const GATEWAY_KEY_ENV: &str = "MASTRA_GATEWAY_API_KEY";
const JUDGE_TYPE: &str = "llm-judge";
const HYDRATION_LIMIT: i64 = 100;

#[derive(Clone)]
pub struct StoredJudgeConfig {
    pub enabled: bool,
    pub gateway_base: Option<String>,
    pub gateway_api_key: Option<String>,
}

impl StoredJudgeConfig {
    pub fn from_process_env() -> Self {
        Self {
            enabled: matches!(
                std::env::var(ENABLE_ENV).ok().as_deref(),
                Some("on") | Some("1")
            ),
            gateway_base: provider_endpoint::mastra_gateway_base().ok(),
            gateway_api_key: std::env::var(GATEWAY_KEY_ENV)
                .ok()
                .filter(|key| !key.is_empty()),
        }
    }
}

pub struct StoredJudgeHandle {
    pub scorer_id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub provider: String,
    pub model_name: String,
    score_min: f64,
    score_max: f64,
}

impl StoredJudgeHandle {
    pub fn public_config(&self) -> Value {
        json!({
            "id": self.scorer_id,
            "name": self.name,
            "description": self.description,
            "type": "agent",
            "judge": {
                "instructions": self.instructions,
                "model": {"provider": self.provider, "name": self.model_name},
                "scoreRange": {"min": self.score_min, "max": self.score_max},
            },
        })
    }

    pub fn public_entry(&self) -> Value {
        json!({
            "scorer": {"config": self.public_config()},
            "agentIds": [],
            "agentNames": [],
            "workflowIds": [],
            "isRegistered": true,
            "source": "stored",
        })
    }

    fn judge_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "score": {
                    "type": "number",
                    "description": format!("Numeric score between {} and {}", self.score_min, self.score_max),
                },
                "reason": {
                    "type": "string",
                    "description": "Brief justification tied to the judge instructions",
                },
            },
            "required": ["score", "reason"],
        })
    }

    fn clamp(&self, score: f64) -> f64 {
        if self.score_min < self.score_max {
            score.clamp(self.score_min, self.score_max)
        } else {
            score
        }
    }
}

pub struct StoredJudgeRuntime {
    handles: BTreeMap<String, StoredJudgeHandle>,
    excluded: Vec<(String, String)>,
}

impl StoredJudgeRuntime {
    pub fn lookup(&self, scorer_id: &str) -> Option<&StoredJudgeHandle> {
        self.handles.get(scorer_id)
    }

    pub fn handles(&self) -> impl Iterator<Item = &StoredJudgeHandle> {
        self.handles.values()
    }
}

#[derive(sqlx::FromRow)]
struct DefinitionRow {
    id: String,
    version_name: Option<String>,
    version_description: Option<String>,
    version_type: Option<String>,
    version_model: Option<Value>,
    version_instructions: Option<String>,
    version_score_range: Option<Value>,
}

#[derive(sqlx::FromRow)]
struct LatestVersionRow {
    name: String,
    description: Option<String>,
    scorer_type: String,
    model: Option<Value>,
    instructions: Option<String>,
    score_range: Option<Value>,
}

#[derive(serde::Deserialize)]
struct JudgeOutput {
    score: f64,
    reason: String,
}

struct Candidate {
    handle: StoredJudgeHandle,
}

pub async fn hydrate(
    pool: &PgPool,
    config: &StoredJudgeConfig,
) -> Result<StoredJudgeRuntime, sqlx::Error> {
    let definitions = sqlx::query_as::<_, DefinitionRow>(
        r#"SELECT d.id,
                  v.name AS version_name, v.description AS version_description,
                  v.type AS version_type, v.model AS version_model,
                  v.instructions AS version_instructions, v."scoreRange" AS version_score_range
           FROM mastra_scorer_definitions d
           LEFT JOIN mastra_scorer_definition_versions v ON v.id = d."activeVersionId"
           ORDER BY d."createdAt" ASC, d.id ASC
           LIMIT $1"#,
    )
    .bind(HYDRATION_LIMIT)
    .fetch_all(pool)
    .await?;
    let mut runtime = StoredJudgeRuntime {
        handles: BTreeMap::new(),
        excluded: Vec::new(),
    };
    for row in definitions {
        match resolve_snapshot(pool, &row).await? {
            Some(snapshot) => match build_candidate(&row.id, &snapshot) {
                Ok(candidate) => match preflight(&candidate.handle.provider, config) {
                    Ok(()) => {
                        runtime.handles.insert(row.id.clone(), candidate.handle);
                    }
                    Err(prerequisite) => runtime
                        .excluded
                        .push((row.id.clone(), prerequisite)),
                },
                Err(reason) => runtime.excluded.push((row.id.clone(), reason)),
            },
            None => runtime
                .excluded
                .push((row.id.clone(), "definition has no version snapshot".to_string())),
        }
    }
    Ok(runtime)
}

struct Snapshot {
    name: String,
    description: Option<String>,
    scorer_type: String,
    model: Option<Value>,
    instructions: Option<String>,
    score_range: Option<Value>,
}

async fn resolve_snapshot(
    pool: &PgPool,
    row: &DefinitionRow,
) -> Result<Option<Snapshot>, sqlx::Error> {
    if row.version_name.is_some() {
        return Ok(Some(Snapshot {
            name: row.version_name.clone().unwrap_or_default(),
            description: row.version_description.clone(),
            scorer_type: row.version_type.clone().unwrap_or_default(),
            model: row.version_model.clone(),
            instructions: row.version_instructions.clone(),
            score_range: row.version_score_range.clone(),
        }));
    }
    let latest = sqlx::query_as::<_, LatestVersionRow>(
        r#"SELECT name, description, type AS scorer_type, model, instructions, "scoreRange" AS score_range
          FROM mastra_scorer_definition_versions
           WHERE "scorerDefinitionId" = $1
           ORDER BY "versionNumber" DESC, id ASC
           LIMIT 1"#,
    )
    .bind(&row.id)
    .fetch_optional(pool)
    .await?;
    Ok(latest.map(|version| Snapshot {
        name: version.name,
        description: version.description,
        scorer_type: version.scorer_type,
        model: version.model,
        instructions: version.instructions,
        score_range: version.score_range,
    }))
}

fn build_candidate(definition_id: &str, snapshot: &Snapshot) -> Result<Candidate, String> {
    if snapshot.scorer_type != JUDGE_TYPE {
        return Err(format!(
            "snapshot type '{}' is not {JUDGE_TYPE}",
            snapshot.scorer_type
        ));
    }
    let instructions = snapshot
        .instructions
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "snapshot has no instructions".to_string())?;
    let model = snapshot
        .model
        .as_ref()
        .and_then(Value::as_object)
        .ok_or_else(|| "snapshot model must be an object".to_string())?;
    let provider = model
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "snapshot model must provide a non-empty provider".to_string())?;
    let model_name = model
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "snapshot model must provide a non-empty name".to_string())?;
    let name = snapshot.name.trim();
    let name = if name.is_empty() { definition_id } else { name };
    let description = snapshot
        .description
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Custom LLM judge scorer: {name}"));
    let (score_min, score_max) = match snapshot.score_range.as_ref().and_then(Value::as_object) {
        Some(range) => (
            range.get("min").and_then(Value::as_f64).unwrap_or(0.0),
            range.get("max").and_then(Value::as_f64).unwrap_or(1.0),
        ),
        None => (0.0, 1.0),
    };
    Ok(Candidate {
        handle: StoredJudgeHandle {
            scorer_id: definition_id.to_owned(),
            name: name.to_owned(),
            description,
            instructions: instructions.to_owned(),
            provider: provider.to_owned(),
            model_name: model_name.to_owned(),
            score_min,
            score_max,
        },
    })
}

fn preflight(provider: &str, config: &StoredJudgeConfig) -> Result<(), String> {
    match provider {
        "openai" => non_empty_env("OPENAI_API_KEY")
            .map(|_| ())
            .ok_or_else(|| "missing process env OPENAI_API_KEY".to_string()),
        "mastra" => {
            if config.gateway_api_key.is_none() {
                return Err("stored judge config missing gateway api key".to_string());
            }
            if config.gateway_base.is_none() {
                return Err("stored judge config missing gateway base".to_string());
            }
            Ok(())
        }
        other => models_dev_preflight(other),
    }
}

fn models_dev_preflight(provider: &str) -> Result<(), String> {
    let entry = models_dev::provider(provider)
        .ok_or_else(|| format!("provider '{provider}' has no models.dev registry entry"))?;
    let names = api_key_env_names(entry);
    if names.is_empty() {
        return Err(format!(
            "provider '{provider}' has no apiKeyEnvVar in the models.dev registry"
        ));
    }
    names
        .iter()
        .find_map(|name| non_empty_env(name))
        .map(|_| ())
        .ok_or_else(|| format!("missing process env {}", names.join(" or ")))?;
    match provider {
        "anthropic" | "google" => Ok(()),
        other => models_dev::base_url(other).map(|_| ()).ok_or_else(|| {
            format!(
                "missing base URL for provider '{other}' (registry url or {}_BASE_URL)",
                other.to_ascii_uppercase().replace('-', "_")
            )
        }),
    }
}

fn api_key_env_names(entry: &Value) -> Vec<String> {
    match entry.get("apiKeyEnvVar") {
        Some(Value::String(name)) => vec![name.clone()],
        Some(Value::Array(names)) => names
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

static EXCLUSION_LOGGED: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn report_exclusions(runtime: &StoredJudgeRuntime) {
    if runtime.excluded.is_empty() {
        return;
    }
    let mut logged = match EXCLUSION_LOGGED.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    for (definition_id, reason) in &runtime.excluded {
        if logged.insert(definition_id.clone()) {
            eprintln!("stored judge '{definition_id}' excluded: {reason}");
        }
    }
}

pub async fn evaluate(
    handle: &StoredJudgeHandle,
    config: &StoredJudgeConfig,
    input_json: Option<&str>,
    output_json: Option<&str>,
    additional_context: Option<&str>,
) -> Result<(f64, String), (StatusCode, String)> {
    let model_id = format!("{}/{}", handle.provider, handle.model_name);
    let mut user = format!(
        "Input: {}\nOutput: {}",
        input_json.unwrap_or("null"),
        output_json.unwrap_or("null")
    );
    if let Some(context) = additional_context {
        user.push_str(&format!("\nAdditional context: {context}"));
    }
    let text = if handle.provider == "mastra" {
        let base = config
            .gateway_base
            .as_deref()
            .ok_or((
                StatusCode::BAD_GATEWAY,
                "Stored judge gateway base missing".to_string(),
            ))?;
        let key = config
            .gateway_api_key
            .as_deref()
            .ok_or((
                StatusCode::BAD_GATEWAY,
                "Stored judge gateway api key missing".to_string(),
            ))?;
        mastra_gateway_completion(
            base,
            key,
            &model_id,
            &handle.instructions,
            &user,
            &handle.judge_schema(),
        )
        .await?
    } else {
        super::factory_mastra_model_dispatch::structured_output_text(
            &model_id,
            &handle.instructions,
            &user,
            &handle.judge_schema(),
        )
        .await?
    };
    let raw = text.ok_or((
        StatusCode::BAD_GATEWAY,
        "Invalid response from model provider".to_string(),
    ))?;
    let parsed: JudgeOutput = serde_json::from_str(raw.trim()).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_string(),
        )
    })?;
    if !parsed.score.is_finite() {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_string(),
        ));
    }
    let reason = parsed.reason.trim();
    if reason.is_empty() {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_string(),
        ));
    }
    Ok((handle.clamp(parsed.score), reason.to_owned()))
}
async fn mastra_gateway_completion(
    base: &str,
    key: &str,
    model_id: &str,
    instructions: &str,
    user: &str,
    schema: &Value,
) -> Result<Option<String>, (StatusCode, String)> {
    let url = format!("{}/v1/chat/completions", base.trim_end_matches('/'));
    let body = json!({
        "model": model_id,
        "messages": [
            {"role": "system", "content": instructions},
            {"role": "user", "content": user},
        ],
        "response_format": {
            "type": "json_schema",
            "json_schema": {"name": "response", "strict": true, "schema": schema},
        },
    });
    let response = reqwest::Client::new()
        .post(&url)
        .bearer_auth(key)
        .json(&body)
        .send()
        .await
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "Model provider request failed".to_string(),
            )
        })?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("Model provider returned HTTP {status}"),
        ));
    }
    let value: Value = response.json().await.map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid response from model provider".to_string(),
        )
    })?;
    Ok(value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned))
}

static UNSUPPORTED_LOGGED: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub async fn report_unsupported(pool: &PgPool, config: &StoredJudgeConfig, scorer_id: &str) {
    if !config.enabled {
        return;
    }
    match hydrate(pool, config).await {
        Ok(runtime) => {
            if runtime.lookup(scorer_id).is_some() {
                let mut logged = match UNSUPPORTED_LOGGED.lock() {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
                if logged.insert(scorer_id.to_owned()) {
                    eprintln!(
                        "stored judge '{scorer_id}' evaluation via generic score persistence is unsupported; score persisted verbatim"
                    );
                }
            }
        }
        Err(error) => eprintln!("Stored judge hydration failed: {error}"),
    }
}

pub struct JudgeScore {
    pub scorer_id: String,
    pub score: f64,
    pub reason: String,
}

pub async fn score_generate_output(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    agent_id: &str,
    run_id: &str,
    input: &Value,
    provider_response: &Value,
    user_id: &str,
    org_id: &str,
) -> Vec<JudgeScore> {
    if !config.enabled {
        return Vec::new();
    }
    let Some(scorers) = input.get("scorers").and_then(Value::as_object) else {
        return Vec::new();
    };
    if scorers.is_empty() {
        return Vec::new();
    }
    let runtime = match hydrate(pool, config).await {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Stored judge hydration failed: {error}");
            return Vec::new();
        }
    };
    report_exclusions(&runtime);
    let Some(output_text) = extract_output_text(provider_response) else {
        return Vec::new();
    };
    let input_text = extract_last_user_text(input);
    let mut results = Vec::new();
    for key in scorers.keys() {
        let Some(handle) = runtime.lookup(key) else {
            continue;
        };
        match evaluate(
            handle,
            config,
            input_text.as_deref(),
            Some(output_text.as_str()),
            None,
        )
        .await
        {
            Ok((score, reason)) => {
                persist_judge_score(
                    pool,
                    handle,
                    key,
                    agent_id,
                    run_id,
                    input,
                    &output_text,
                    user_id,
                    org_id,
                    score,
                    &reason,
                )
                .await;
                results.push(JudgeScore {
                    scorer_id: key.clone(),
                    score,
                    reason,
                });
            }
            Err((_, message)) => {
                eprintln!("stored judge '{key}' evaluation failed: {message}");
            }
        }
    }
    results
}

async fn persist_judge_score(
    pool: &PgPool,
    handle: &StoredJudgeHandle,
    scorer_id: &str,
    agent_id: &str,
    run_id: &str,
    input: &Value,
    output_text: &str,
    user_id: &str,
    org_id: &str,
    score: f64,
    reason: &str,
) {
    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now();
    let now_naive = now.naive_utc();
    let scorer_config = json!({"config": handle.public_config()});
    let input_json = input.get("messages").cloned().unwrap_or(Value::Null);
    let output_json = json!({"text": output_text});
    let result = sqlx::query(
        r#"INSERT INTO mastra_scorers (id, "userId", "organizationId", "scorerId", "entityId", "entityType", "runId", scorer, score, reason, input, output, entity, source, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8::jsonb,$9,$10,$11::jsonb,$12::jsonb,$13::jsonb,$14,$15,$16,$17,$18)"#,
    )
    .bind(&id)
    .bind(user_id)
    .bind(org_id)
    .bind(scorer_id)
    .bind(agent_id)
    .bind("AGENT")
    .bind(run_id)
    .bind(scorer_config.to_string())
    .bind(score)
    .bind(reason)
    .bind(input_json.to_string())
    .bind(output_json.to_string())
    .bind(json!({"kind": "agent"}).to_string())
    .bind("LIVE")
    .bind(now_naive)
    .bind(now_naive)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await;
    if let Err(error) = result {
        eprintln!("stored judge score persistence failed: {error}");
    }
}

fn extract_output_text(response: &Value) -> Option<String> {
    if let Some(content) = response["choices"][0]["message"]["content"].as_str() {
        return Some(content.to_owned());
    }
    let mut parts = Vec::new();
    collect_text_parts(&response["output"], &mut parts);
    collect_text_parts(&response["content"], &mut parts);
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn extract_last_user_text(input: &Value) -> Option<String> {
    let messages = input.get("messages")?.as_array()?;
    for message in messages.iter().rev() {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let content = message.get("content")?;
        if let Some(text) = content.as_str() {
            return Some(text.to_owned());
        }
        let mut parts = Vec::new();
        collect_text_parts(content, &mut parts);
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

fn collect_text_parts(value: &Value, parts: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_text_parts(item, parts);
            }
        }
        Value::Object(map) => {
            if let Some(text) = map
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| map.get("content").and_then(Value::as_str))
            {
                parts.push(text.to_owned());
            }
            if let Some(nested) = map.get("content").filter(|content| !content.is_string()) {
                collect_text_parts(nested, parts);
            }
        }
        _ => {}
    }
}
