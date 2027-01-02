use std::{borrow::Cow, sync::LazyLock};

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::{
    CONFIG, Head, VERSION_CONFIG, denied, export::referencing_dependents, native_json,
    parsed_version, read_body, resolve_in, response, validation,
};
use crate::units::{
    factory_scarlett_api_agents::agent_is_registered,
    factory_scarlett_api_stored_resources::requested_project,
    parity::mastra::stored_scope::{StoredAction, StoredScope},
};

const BEGIN: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";
const RETAINED_VERSIONS: i64 = 50;

static VERSION_INSERT: LazyLock<String> = LazyLock::new(|| {
    let config_exprs = VERSION_CONFIG.iter().map(|field| match *field {
        "name" | "instructions" => format!("COALESCE($2::jsonb ->> '{field}', '')"),
        "description" | "skillsFormat" => format!("$2::jsonb ->> '{field}'"),
        "model" => format!("COALESCE($2::jsonb -> '{field}', '{{}}'::jsonb)"),
        _ => format!("$2::jsonb -> '{field}'"),
    });
    let mut columns = vec![
        "id".to_owned(),
        "\"agentId\"".to_owned(),
        "\"versionNumber\"".to_owned(),
    ];
    columns.extend(VERSION_CONFIG.iter().map(|field| format!("\"{field}\"")));
    columns.extend([
        "\"changedFields\"".into(),
        "\"changeMessage\"".into(),
        "\"createdAt\"".into(),
        "org_id".into(),
        "project_id".into(),
    ]);
    let mut values = vec![
        "gen_random_uuid()::text".to_owned(),
        "$1".to_owned(),
        r#"COALESCE((SELECT MAX("versionNumber")+1 FROM scarlett_agent_versions
            WHERE "agentId"=$1 AND org_id=$6 AND project_id=$7::uuid),1)"#
            .to_owned(),
    ];
    values.extend(config_exprs);
    values.extend([
        "$3::jsonb".into(),
        "$4".into(),
        "now()".into(),
        "$6".into(),
        "$7::uuid".into(),
    ]);
    format!(
        "INSERT INTO scarlett_agent_versions ({}) VALUES ({}) \
         RETURNING id, CASE WHEN $5 THEN to_jsonb(scarlett_agent_versions.*) END",
        columns.join(","),
        values.join(","),
    )
});

#[derive(Debug, thiserror::Error)]
pub(super) enum WriteError {
    #[error("agent not found")]
    MissingAgent,
    #[error("agent belongs to another user")]
    Denied,
    #[error("{1}")]
    Rejected(StatusCode, Cow<'static, str>),
    #[error("version not found")]
    MissingVersion(String),
    #[error("version belongs to a different agent")]
    ForeignVersion(String),
    #[error("version is active")]
    ActiveVersion,
    #[error("agent already exists")]
    DuplicateAgent,
    #[error("agent is referenced by other stored agents")]
    ReferencedBy(Vec<Value>),
    #[error("stored version configuration is invalid")]
    InvalidSnapshot,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

enum Target {
    Agent,
    Versions,
}

impl Target {
    fn reply(self, result: Result<Value, WriteError>, id: &str, headers: &HeaderMap) -> Response {
        let error = match result {
            Ok(value) => return native_json(StatusCode::OK, value, headers),
            Err(error) => error,
        };
        let (status, message) = match error {
            WriteError::MissingAgent => {
                let label = match self {
                    Self::Agent => "Stored agent",
                    Self::Versions => "Agent",
                };
                (
                    StatusCode::NOT_FOUND,
                    format!("{label} with id {id} not found"),
                )
            }
            WriteError::Denied => return denied(headers),
            WriteError::Rejected(status, message) => (status, message.into_owned()),
            WriteError::MissingVersion(version_id) => (
                StatusCode::NOT_FOUND,
                format!("Version with id {version_id} not found"),
            ),
            WriteError::ForeignVersion(version_id) => (
                StatusCode::NOT_FOUND,
                format!("Version with id {version_id} not found for agent {id}"),
            ),
            WriteError::ActiveVersion => (
                StatusCode::BAD_REQUEST,
                "Cannot delete the active version. Activate a different version first.".into(),
            ),
            WriteError::DuplicateAgent => (
                StatusCode::CONFLICT,
                format!("Agent with id {id} already exists"),
            ),
            WriteError::ReferencedBy(dependents) => (
                StatusCode::CONFLICT,
                format!(
                    "Agent {id} is referenced by other stored agents: {}. Remove those references first.",
                    dependents
                        .iter()
                        .filter_map(|dependent| dependent.get("id").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
            WriteError::InvalidSnapshot => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Stored version configuration is invalid".into(),
            ),
            WriteError::Database(error) => return super::storage_failure(&error, headers),
        };
        response(status, message, headers)
    }
}

struct AgentWrite<'a> {
    tx: Transaction<'static, Postgres>,
    scope: &'a StoredScope,
    id: &'a str,
    active: Option<String>,
}

impl<'a> AgentWrite<'a> {
    async fn lock(
        pool: &PgPool,
        scope: &'a StoredScope,
        id: &'a str,
        action: StoredAction,
    ) -> Result<Self, WriteError> {
        let mut tx = pool.begin_with(BEGIN).await?;
        let (active, owner) = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            r#"SELECT "activeVersionId", "authorId" FROM scarlett_agents
               WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid FOR UPDATE"#,
        )
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(WriteError::MissingAgent)?;
        let head = Head {
            owner,
            status: String::new(),
            visibility: None,
        };
        if !head.allows(scope, action, id, false) {
            return Err(WriteError::Denied);
        }
        Ok(Self {
            tx,
            scope,
            id,
            active,
        })
    }

    async fn insert(
        pool: &PgPool,
        scope: &'a StoredScope,
        id: &'a str,
        body: &Value,
    ) -> Result<Self, WriteError> {
        let mut tx = pool.begin_with(BEGIN).await?;
        let visibility = body
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or("private");
        let inserted = sqlx::query(
            r#"INSERT INTO scarlett_agents
               (id,status,"authorId",visibility,metadata,"favoriteCount","createdAt","updatedAt",org_id,project_id)
               VALUES ($1,'draft',$2,$3,$4,0,now(),now(),$5,$6::uuid) ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(scope.user_id())
        .bind(visibility)
        .bind(body.get("metadata"))
        .bind(scope.org_id())
        .bind(scope.project_key())
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(WriteError::DuplicateAgent);
        }
        Ok(Self {
            tx,
            scope,
            id,
            active: None,
        })
    }

    async fn resolved(&mut self, status: &str) -> Result<Value, sqlx::Error> {
        resolve_in(&mut *self.tx, self.scope, self.id, status, None)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    async fn version_result<T>(
        &mut self,
        version_id: &str,
        result: Option<T>,
    ) -> Result<T, WriteError> {
        if let Some(value) = result {
            return Ok(value);
        }
        let foreign: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM scarlett_agent_versions WHERE id=$1 AND "agentId"<>$2
               AND org_id=$3 AND project_id=$4::uuid)"#,
        )
        .bind(version_id)
        .bind(self.id)
        .bind(self.scope.org_id())
        .bind(self.scope.project_key())
        .fetch_one(&mut *self.tx)
        .await?;
        Err(if foreign {
            WriteError::ForeignVersion(version_id.to_owned())
        } else {
            WriteError::MissingVersion(version_id.to_owned())
        })
    }

    async fn version_number(&mut self, version_id: &str) -> Result<i32, WriteError> {
        let number = sqlx::query_scalar(
            r#"SELECT "versionNumber" FROM scarlett_agent_versions
               WHERE "agentId"=$1 AND id=$2 AND org_id=$3 AND project_id=$4::uuid"#,
        )
        .bind(self.id)
        .bind(version_id)
        .bind(self.scope.org_id())
        .bind(self.scope.project_key())
        .fetch_optional(&mut *self.tx)
        .await?;
        self.version_result(version_id, number).await
    }

    async fn publish(&mut self, version_id: &str) -> Result<(), sqlx::Error> {
        if self.active.as_deref() == Some(version_id) {
            return Ok(());
        }
        let result = sqlx::query(
            r#"UPDATE scarlett_agents SET "activeVersionId"=$2,status='published',"updatedAt"=now()
               WHERE id=$1 AND org_id=$3 AND project_id=$4::uuid
               AND ("activeVersionId" IS DISTINCT FROM $2 OR status IS DISTINCT FROM 'published')"#,
        )
        .bind(self.id)
        .bind(version_id)
        .bind(self.scope.org_id())
        .bind(self.scope.project_key())
        .execute(&mut *self.tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        self.active = Some(version_id.to_owned());
        Ok(())
    }

    async fn delete_version(&mut self, version_id: &str) -> Result<i32, WriteError> {
        if self.active.as_deref() == Some(version_id) {
            self.version_number(version_id).await?;
            return Err(WriteError::ActiveVersion);
        }
        let deleted = sqlx::query_scalar(
            r#"DELETE FROM scarlett_agent_versions WHERE "agentId"=$1 AND id=$2
               AND org_id=$3 AND project_id=$4::uuid RETURNING "versionNumber""#,
        )
        .bind(self.id)
        .bind(version_id)
        .bind(self.scope.org_id())
        .bind(self.scope.project_key())
        .fetch_optional(&mut *self.tx)
        .await?;
        self.version_result(version_id, deleted).await
    }

    async fn restore(&mut self, version_id: &str) -> Result<Value, WriteError> {
        let source: Option<(i32, Value, Value)> = sqlx::query_as(
            r#"SELECT v."versionNumber", to_jsonb(v),
                      (SELECT to_jsonb(latest) FROM scarlett_agent_versions latest
                       WHERE latest."agentId"=$1 AND latest.org_id=$3 AND latest.project_id=$4::uuid
                       ORDER BY latest."versionNumber" DESC LIMIT 1)
               FROM scarlett_agent_versions v
               WHERE v."agentId"=$1 AND v.id=$2 AND v.org_id=$3 AND v.project_id=$4::uuid"#,
        )
        .bind(self.id)
        .bind(version_id)
        .bind(self.scope.org_id())
        .bind(self.scope.project_key())
        .fetch_optional(&mut *self.tx)
        .await?;
        let (number, config, latest) = self.version_result(version_id, source).await?;
        let changed = super::SNAPSHOT_CONFIG_FIELDS
            .iter()
            .filter(|field| latest.get(**field) != config.get(**field))
            .map(|field| json!(field))
            .collect();
        let mut config = parsed_version(config);
        if let Some(record) = config.as_object_mut()
            && record.get("description").is_some_and(Value::is_null)
        {
            record.remove("description");
        }
        if config
            .as_object()
            .is_none_or(|config| !super::snapshot_config_issues(config).is_empty())
        {
            return Err(WriteError::InvalidSnapshot);
        }
        self.insert_snapshot(
            &config,
            Some(&format!("Restored from version {number}")),
            Value::Array(changed),
        )
        .await
        .map_err(Into::into)
    }

    async fn insert_version(
        &mut self,
        config: &Value,
        message: Option<&str>,
        changed: Value,
        return_snapshot: bool,
    ) -> Result<(String, Option<Value>), sqlx::Error> {
        sqlx::query_as(VERSION_INSERT.as_str())
            .bind(self.id)
            .bind(config)
            .bind(changed)
            .bind(message)
            .bind(return_snapshot)
            .bind(self.scope.org_id())
            .bind(self.scope.project_key())
            .fetch_one(&mut *self.tx)
            .await
    }

    async fn insert_snapshot(
        &mut self,
        config: &Value,
        message: Option<&str>,
        changed: Value,
    ) -> Result<Value, sqlx::Error> {
        let (_, snapshot) = self.insert_version(config, message, changed, true).await?;
        snapshot.map(parsed_version).ok_or(sqlx::Error::RowNotFound)
    }

    async fn retain(&mut self) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"WITH versions AS (
                   SELECT id, "versionNumber" FROM scarlett_agent_versions
                   WHERE "agentId"=$1 AND org_id=$2 AND project_id=$3::uuid
               )
               DELETE FROM scarlett_agent_versions WHERE id IN (
                   SELECT id FROM versions WHERE id IS DISTINCT FROM $4 ORDER BY "versionNumber" ASC
                   LIMIT GREATEST((SELECT COUNT(*) FROM versions)-$5, 0)
               )"#,
        )
        .bind(self.id)
        .bind(self.scope.org_id())
        .bind(self.scope.project_key())
        .bind(&self.active)
        .bind(RETAINED_VERSIONS)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn finish(self, value: Value) -> Result<Value, WriteError> {
        self.tx.commit().await?;
        Ok(value)
    }
}

async fn provider_refusal(pool: &PgPool, body: &Value, headers: &HeaderMap) -> Option<Response> {
    match super::model_provider_issues(pool, body).await {
        Ok(issues) if issues.is_empty() => None,
        Ok(issues) => Some(super::invalid_issues(issues, headers)),
        Err(_) => Some(response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        )),
    }
}

pub(super) async fn create(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let prompts = validation::prompt_scope(request.extensions());
    match read_body(request, headers).await {
        Ok(body) => create_from_body(pool, scope, &prompts, &body, headers).await,
        Err(response) => response,
    }
}

pub(super) async fn create_from_body(
    pool: &PgPool,
    scope: &StoredScope,
    prompt_scope: &str,
    body: &Value,
    headers: &HeaderMap,
) -> Response {
    let Some(name) = body.get("name").and_then(Value::as_str) else {
        return super::invalid_body(headers);
    };
    let Some(object) = body.as_object() else {
        return super::invalid_body(headers);
    };
    let issues = super::snapshot_config_issues(object);
    if !issues.is_empty() {
        return super::invalid_issues(issues, headers);
    }
    if let Some(refused) = provider_refusal(pool, body, headers).await {
        return refused;
    }
    let id = match body.get("id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => super::agent_clone::slug(name),
    };
    if id.is_empty() {
        return response(
            StatusCode::BAD_REQUEST,
            "Could not derive agent ID from name. Please provide an explicit id.",
            headers,
        );
    }
    let created = create_agent(
        pool,
        scope,
        prompt_scope,
        requested_project(headers).as_deref(),
        &id,
        body,
    )
    .await;
    Target::Agent.reply(created, &id, headers)
}

async fn create_agent(
    pool: &PgPool,
    scope: &StoredScope,
    prompt_scope: &str,
    project: Option<&str>,
    id: &str,
    body: &Value,
) -> Result<Value, WriteError> {
    validation::check_avatar(body)?;
    let mut config = validation::owned_configuration(id, body)?.into_owned();
    validation::normalize_browser(&mut config);
    if !agent_is_registered(id) {
        validation::align_models(None, &mut config);
    }
    let mut writer = AgentWrite::insert(pool, scope, id, body).await?;
    validation::check_prompt_references(
        &mut *writer.tx,
        prompt_scope,
        project,
        config.get("instructions"),
    )
    .await?;
    let changed = CONFIG
        .iter()
        .filter(|field| config.get(**field).is_some())
        .map(|field| json!(field))
        .collect();
    let (version_id, _) = writer
        .insert_version(
            &config,
            Some("Initial version"),
            Value::Array(changed),
            false,
        )
        .await?;
    if body.get("autoPublish").and_then(Value::as_bool) != Some(false) {
        writer.publish(&version_id).await?;
    }
    let value = writer.resolved("published").await?;
    writer.finish(value).await
}

pub(super) async fn update(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let prompts = validation::prompt_scope(request.extensions());
    let mut body = match read_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let object = match super::mutation_object(&body) {
        Ok(object) => object,
        Err(issue) => return super::invalid_issues(vec![issue], headers),
    };
    let mut issues = super::snapshot_config_issues(object);
    if let Some(issue) = super::patch_change_message_issue(&body) {
        issues.push(issue);
    }
    if !issues.is_empty() {
        return super::invalid_issues(issues, headers);
    }
    if let Some(refused) = provider_refusal(pool, &body, headers).await {
        return refused;
    }
    super::normalize_patch_change_message(&mut body);
    let updated = update_agent(
        pool,
        scope,
        &prompts,
        requested_project(headers).as_deref(),
        id,
        body,
    )
    .await;
    Target::Agent.reply(updated, id, headers)
}

async fn update_agent(
    pool: &PgPool,
    scope: &StoredScope,
    prompt_scope: &str,
    project: Option<&str>,
    id: &str,
    mut body: Value,
) -> Result<Value, WriteError> {
    let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Edit).await?;
    validation::check_avatar(&body)?;
    let config = writer.resolved("draft").await?;
    let changes_configuration = CONFIG.iter().any(|field| body.get(*field).is_some());
    if agent_is_registered(id) {
        if changes_configuration && let Some(body) = body.as_object_mut() {
            if !body.contains_key("instructions")
                && let Some(saved) = config.get("instructions")
            {
                body.insert("instructions".to_owned(), saved.clone());
            }
        }
        if changes_configuration {
            let owned = validation::owned_configuration(id, &body)?.into_owned();
            if let Some(body) = body.as_object_mut() {
                body.retain(|field, _| {
                    !CONFIG.contains(&field.as_str()) || owned.get(field).is_some()
                });
            }
        }
    } else {
        validation::align_models(Some(&config), &mut body);
    }
    if body.get("browser").and_then(Value::as_bool) == Some(true)
        && config.get("browser").is_some_and(Value::is_boolean)
    {
        body["browser"] = Value::Null;
    }
    validation::normalize_browser(&mut body);
    if changes_configuration {
        let instructions = body
            .get("instructions")
            .or_else(|| config.get("instructions"));
        validation::check_prompt_references(&mut *writer.tx, prompt_scope, project, instructions)
            .await?;
    }
    patch_locked(writer, config, &body).await
}

pub(super) async fn edit_model_list(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
    edit: impl FnOnce(&mut [Value]) -> Result<(), Response>,
) -> Result<(Option<String>, Value), Response> {
    let failure = |error| Target::Agent.reply(Err(error), id, headers);
    let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Edit)
        .await
        .map_err(failure)?;
    let config = writer
        .resolved("draft")
        .await
        .map_err(|e| failure(e.into()))?;
    let Some(mut list) = config
        .get("modelList")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
        .cloned()
    else {
        return Err(response(
            StatusCode::BAD_REQUEST,
            "Agent model list is not found or empty",
            headers,
        ));
    };
    edit(&mut list)?;
    let mut updated = patch_locked(writer, config, &json!({"modelList":list}))
        .await
        .map_err(failure)?;
    Ok((
        updated["activeVersionId"].as_str().map(str::to_owned),
        updated["modelList"].take(),
    ))
}

fn merged_metadata(config: &Value, body: &Value) -> Option<Value> {
    let patch = body.get("metadata")?.as_object()?;
    let mut metadata = config
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    metadata.extend(
        patch
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    let metadata = Value::Object(metadata);
    (config.get("metadata") != Some(&metadata)).then_some(metadata)
}

async fn patch_locked(
    mut writer: AgentWrite<'_>,
    mut config: Value,
    body: &Value,
) -> Result<Value, WriteError> {
    let fields: Vec<_> = CONFIG
        .iter()
        .filter(|field| {
            body.get(**field)
                .is_some_and(|value| config.get(**field).unwrap_or(&Value::Null) != value)
        })
        .collect();
    let metadata = merged_metadata(&config, body);
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|value| config[key].as_str() != Some(value))
    };
    let (author, visibility) = (text("authorId"), text("visibility"));
    if metadata.is_some() || author.is_some() || visibility.is_some() || !fields.is_empty() {
        sqlx::query(
            r#"UPDATE scarlett_agents SET metadata=COALESCE($4,metadata),
               "authorId"=COALESCE($5,"authorId"),visibility=COALESCE($6,visibility),"updatedAt"=now()
               WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        )
        .bind(writer.id)
        .bind(writer.scope.org_id())
        .bind(writer.scope.project_key())
        .bind(&metadata)
        .bind(author)
        .bind(visibility)
        .execute(&mut *writer.tx)
        .await?;
    }
    if !fields.is_empty() {
        for field in &fields {
            config[**field] = body[**field].clone();
        }
        let message = body
            .get("changeMessage")
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
            .unwrap_or("Auto-saved after edit");
        let changed = fields.iter().map(|field| json!(field)).collect();
        let (version_id, _) = writer
            .insert_version(&config, Some(message), Value::Array(changed), false)
            .await?;
        if body.get("autoPublish").and_then(Value::as_bool) == Some(true) {
            writer.publish(&version_id).await?;
        }
        writer.retain().await?;
    }
    let value = writer.resolved("draft").await?;
    writer.finish(value).await
}

pub(super) async fn agent_delete(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Response {
    Target::Agent.reply(delete_agent(pool, scope, id).await, id, headers)
}

async fn delete_agent(pool: &PgPool, scope: &StoredScope, id: &str) -> Result<Value, WriteError> {
    let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Delete).await?;
    let dependents = referencing_dependents(&mut *writer.tx, scope, id).await?;
    if !dependents.visible.is_empty() {
        return Err(WriteError::ReferencedBy(dependents.visible));
    }
    for statement in [
        r#"DELETE FROM scarlett_favorites
           WHERE "entityType"='agent' AND "entityId"=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        r#"DELETE FROM scarlett_agent_versions WHERE "agentId"=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        "DELETE FROM scarlett_agents WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid",
    ] {
        sqlx::query(statement)
            .bind(id)
            .bind(scope.org_id())
            .bind(scope.project_key())
            .execute(&mut *writer.tx)
            .await?;
    }
    writer
        .finish(json!({"success":true,"message":format!("Agent {id} deleted successfully")}))
        .await
}

pub(super) async fn create_version(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let body = match read_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if let Some(issue) = super::version_change_message_issue(&body) {
        return super::invalid_issues(vec![issue], headers);
    }
    let message = body.get("changeMessage").and_then(Value::as_str);
    Target::Versions.reply(append_version(pool, scope, id, message).await, id, headers)
}

async fn append_version(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    message: Option<&str>,
) -> Result<Value, WriteError> {
    let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Edit).await?;
    let latest = writer.resolved("draft").await?;
    let snapshot = writer.resolved("published").await?;
    let changed = CONFIG
        .iter()
        .filter(|field| latest.get(**field) != snapshot.get(**field))
        .map(|field| json!(field))
        .collect();
    let value = writer
        .insert_snapshot(&snapshot, message, Value::Array(changed))
        .await?;
    writer.retain().await?;
    writer.finish(value).await
}

pub(super) async fn delete_version(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    version_id: &str,
    headers: &HeaderMap,
) -> Response {
    let deleted = async {
        let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Delete).await?;
        let number = writer.delete_version(version_id).await?;
        writer
            .finish(json!({
                "success":true,
                "message":format!("Version {number} deleted successfully")
            }))
            .await
    };
    Target::Versions.reply(deleted.await, id, headers)
}

pub(super) async fn restore(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    version_id: &str,
    headers: &HeaderMap,
) -> Response {
    let restored = async {
        let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Edit).await?;
        let value = writer.restore(version_id).await?;
        writer.retain().await?;
        writer.finish(value).await
    };
    Target::Versions.reply(restored.await, id, headers)
}

pub(super) async fn activate(
    pool: &PgPool,
    scope: &StoredScope,
    prompt_scope: &str,
    id: &str,
    version_id: &str,
    headers: &HeaderMap,
) -> Response {
    let activated = async {
        let mut writer = AgentWrite::lock(pool, scope, id, StoredAction::Edit).await?;
        let number = writer.version_number(version_id).await?;
        let version = resolve_in(&mut *writer.tx, scope, id, "draft", Some(version_id))
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        let instructions = version.get("instructions");
        validation::check_prompt_references(
            &mut *writer.tx,
            prompt_scope,
            requested_project(headers).as_deref(),
            instructions,
        )
        .await?;
        writer.publish(version_id).await?;
        writer
            .finish(json!({
                "success":true,
                "message":format!("Version {number} is now active"),
                "activeVersionId":version_id
            }))
            .await
    };
    Target::Versions.reply(activated.await, id, headers)
}
