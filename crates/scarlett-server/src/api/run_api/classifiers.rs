use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json as StoredJson};
use uuid::Uuid;

use super::models::{
    ApiError, Caller, CompletionContentPart, CompletionMessage, CompletionRole,
    CreateCompletionRequest, ModelsService,
};

const MAX_CLASSIFIERS: i64 = 100;
const MAX_INPUT_BYTES: usize = 32_768;
const BODY_LIMIT: usize = 65_536;

#[derive(Clone)]
struct Registry {
    pool: PgPool,
    models: ModelsService,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    name: String,
    provider: String,
    model: String,
    instructions: String,
    labels: Vec<String>,
}

#[derive(Serialize, sqlx::FromRow)]
pub(in crate::units) struct Classifier {
    id: Uuid,
    name: String,
    provider: String,
    model: String,
    instructions: String,
    labels: StoredJson<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    input: String,
}

pub(super) fn router(pool: PgPool, models: ModelsService) -> Router {
    Router::new()
        .route("/api/v1/classifiers", get(list_route).post(create))
        .route("/api/v1/classifiers/by-name/{name}", get(by_name))
        .route("/api/v1/classifiers/{id}", get(by_id).delete(delete))
        .route("/api/v1/classifiers/{id}/classify", post(classify))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(Registry { pool, models })
}

pub(in crate::units) async fn list(
    pool: &PgPool,
    org: &str,
    project: Uuid,
) -> Result<Vec<Classifier>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, name, provider, model, instructions, labels FROM public.scarlett_project_classifiers \
         WHERE org_id = $1 AND project_id = $2 ORDER BY name LIMIT $3",
    )
    .bind(org)
    .bind(project)
    .bind(MAX_CLASSIFIERS)
    .fetch_all(pool)
    .await
}

async fn list_route(
    State(registry): State<Registry>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let classifiers = list(&registry.pool, &caller.org_id, caller.scope.project_id())
        .await
        .map_err(storage_error)?;
    Ok(Json(json!({"data": classifiers})))
}

impl Definition {
    fn valid(&self) -> bool {
        bounded(&self.name, 128)
            && !self.name.contains('/')
            && self.name != "."
            && self.name != ".."
            && self.name.trim() == self.name
            && bounded(&self.provider, 128)
            && bounded(&self.model, 256)
            && bounded(&self.instructions, 4096)
            && (2..=32).contains(&self.labels.len())
            && self.labels.iter().enumerate().all(|(index, label)| {
                bounded(label, 128)
                    && label.trim() == label
                    && !self
                        .labels
                        .iter()
                        .take(index)
                        .any(|previous| previous == label)
            })
    }
}

fn bounded(value: &str, max: usize) -> bool {
    value.len() <= max && !value.trim().is_empty() && !value.contains('\0')
}

async fn create(
    State(registry): State<Registry>,
    Extension(caller): Extension<Caller>,
    Json(definition): Json<Definition>,
) -> Result<impl IntoResponse, ApiError> {
    if !definition.valid() {
        return Err(ApiError::bad_request(
            "Provide a name, provider, model, instructions and 2 to 32 unique labels within their size limits",
        ));
    }
    let project = caller.scope.project_id();
    let org = &caller.org_id;
    let mut tx = registry.pool.begin().await.map_err(storage_error)?;
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.projects WHERE org_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(org)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage_error)?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Project not found"))?;
    let classifier = sqlx::query_as::<_, Classifier>(
        "INSERT INTO public.scarlett_project_classifiers (org_id, project_id, id, name, provider, model, instructions, labels) \
         SELECT $1, $2, $3, $4, $5, $6, $7, $8 WHERE \
         (SELECT count(*) FROM public.scarlett_project_classifiers WHERE org_id = $1 AND project_id = $2) < $9 \
         ON CONFLICT (org_id, project_id, name) DO NOTHING RETURNING id, name, provider, model, instructions, labels",
    )
    .bind(org).bind(project).bind(Uuid::new_v4()).bind(definition.name)
    .bind(definition.provider).bind(definition.model).bind(definition.instructions)
    .bind(StoredJson(definition.labels)).bind(MAX_CLASSIFIERS)
    .fetch_optional(&mut *tx).await.map_err(storage_error)?
    .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Classifier name is in use or project is at capacity"))?;
    tx.commit().await.map_err(storage_error)?;
    Ok((StatusCode::CREATED, Json(classifier)))
}

async fn by_name(
    State(registry): State<Registry>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
) -> Result<Json<Classifier>, ApiError> {
    Ok(Json(named(&registry.pool, &caller, &name).await?))
}

async fn named(pool: &PgPool, caller: &Caller, name: &str) -> Result<Classifier, ApiError> {
    sqlx::query_as(
        "SELECT id, name, provider, model, instructions, labels FROM public.scarlett_project_classifiers \
         WHERE org_id = $1 AND project_id = $2 AND name = $3",
    )
    .bind(&caller.org_id).bind(caller.scope.project_id()).bind(name)
    .fetch_optional(pool).await.map_err(storage_error)?.ok_or_else(not_found)
}

async fn lookup(pool: &PgPool, caller: &Caller, id: Uuid) -> Result<Classifier, ApiError> {
    sqlx::query_as(
        "SELECT id, name, provider, model, instructions, labels FROM public.scarlett_project_classifiers \
         WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(&caller.org_id).bind(caller.scope.project_id()).bind(id)
    .fetch_optional(pool).await.map_err(storage_error)?.ok_or_else(not_found)
}

async fn by_id(
    State(registry): State<Registry>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<Uuid>,
) -> Result<Json<Classifier>, ApiError> {
    Ok(Json(lookup(&registry.pool, &caller, id).await?))
}

async fn delete(
    State(registry): State<Registry>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let rows = sqlx::query(
        "DELETE FROM public.scarlett_project_classifiers WHERE org_id = $1 AND project_id = $2 AND id = $3",
    )
    .bind(&caller.org_id).bind(caller.scope.project_id()).bind(id)
    .execute(&registry.pool).await.map_err(storage_error)?.rows_affected();
    if rows == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(in crate::units) async fn classify_by_reference(
    pool: &PgPool,
    models: &ModelsService,
    caller: &Caller,
    reference: &str,
    input: String,
) -> Result<Value, ApiError> {
    if !bounded(&input, MAX_INPUT_BYTES) {
        return Err(ApiError::bad_request(
            "Classification input must be 1 to 32768 bytes",
        ));
    }
    let classifier = match Uuid::parse_str(reference) {
        Ok(id) => lookup(pool, caller, id).await?,
        Err(_) => named(pool, caller, reference).await?,
    };
    let request = classifier.request(input);
    let completion = models.prepare_completion(caller, &request).await?;
    let output = models
        .structured_output(completion)
        .await
        .map_err(|_| invalid_result())?
        .ok_or_else(invalid_result)?;
    classifier.result(&output)
}

async fn classify(
    State(registry): State<Registry>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<Uuid>,
    Json(input): Json<Input>,
) -> Result<Json<Value>, ApiError> {
    let output = classify_by_reference(
        &registry.pool,
        &registry.models,
        &caller,
        &id.to_string(),
        input.input,
    )
    .await?;
    Ok(Json(output))
}

impl Classifier {
    fn request(&self, input: String) -> CreateCompletionRequest {
        CreateCompletionRequest {
            provider: Some(self.provider.clone()),
            model: Some(self.model.clone()),
            system: Some(self.instructions.clone()),
            messages: vec![CompletionMessage {
                role: CompletionRole::User,
                content: vec![CompletionContentPart::Text { text: input }],
                name: None,
                tool_call_id: None,
            }],
            stream: false,
            tools: Vec::new(),
            tool_choice: None,
            response_format: None,
            schema: Some(
                json!({"type": "object", "required": ["label"], "additionalProperties": false,
                "properties": {"label": {"type": "string", "enum": self.labels.0}}}),
            ),
            max_output_tokens: Some(512),
            temperature: None,
            top_p: None,
            stop_sequences: Vec::new(),
            reasoning_effort: None,
            speed: None,
            metadata: Default::default(),
            provider_options: Default::default(),
        }
    }

    fn result(&self, output: &Value) -> Result<Value, ApiError> {
        let label = output
            .as_object()
            .filter(|object| object.len() == 1)
            .and_then(|object| object.get("label"))
            .and_then(Value::as_str)
            .filter(|label| self.labels.0.iter().any(|entry| entry == label))
            .ok_or_else(invalid_result)?;
        Ok(json!({"classifier_id": self.id, "label": label}))
    }
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Classifier not found")
}

fn storage_error(_: sqlx::Error) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Classifier storage unavailable",
    )
}

fn invalid_result() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "Model did not return a configured classifier label",
    )
}
