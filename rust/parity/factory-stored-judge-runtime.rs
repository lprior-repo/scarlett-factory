use std::collections::{BTreeMap, HashSet};
use std::sync::{LazyLock, Mutex};

use axum::http::StatusCode;
use factory_turn::{models_dev, provider_endpoint};
use serde_json::{Value, json};
use sqlx::PgPool;

const ENABLE_ENV: &str = "MASTRA_STORED_JUDGE_RUNTIME";
const JUDGE_TYPE: &str = "llm-judge";
const HYDRATION_LIMIT: i64 = 100;

pub fn enabled() -> bool {
    matches!(
        std::env::var(ENABLE_ENV).ok().as_deref(),
        Some("on") | Some("1")
    )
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

pub async fn hydrate(pool: &PgPool) -> Result<StoredJudgeRuntime, sqlx::Error> {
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
                Ok(candidate) => match preflight(&candidate.handle.provider) {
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

fn preflight(provider: &str) -> Result<(), String> {
    match provider {
        "openai" => non_empty_env("OPENAI_API_KEY")
            .map(|_| ())
            .ok_or_else(|| "missing process env OPENAI_API_KEY".to_string()),
        "mastra" => {
            non_empty_env("MASTRA_GATEWAY_API_KEY")
                .ok_or_else(|| "missing process env MASTRA_GATEWAY_API_KEY".to_string())?;
            provider_endpoint::mastra_gateway_base()
                .map(|_| ())
                .map_err(|_| "invalid MASTRA_GATEWAY_URL".to_string())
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
    let text = super::factory_mastra_model_dispatch::structured_output_text(
        &model_id,
        &handle.instructions,
        &user,
        &handle.judge_schema(),
    )
    .await?;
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