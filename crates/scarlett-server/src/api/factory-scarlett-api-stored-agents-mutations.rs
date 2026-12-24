use std::sync::LazyLock;

use axum::{
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::{
    CONFIG, VERSION_CONFIG, hono_param, native_json, parsed_version, read_body, resolve, response,
};

const BEGIN: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";
use super::super::factory_request_auth::LOCAL_USER_ID;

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
    ]);
    let mut values = vec![
        "gen_random_uuid()::text".to_owned(),
        "$1".to_owned(),
        r#"COALESCE((SELECT MAX("versionNumber")+1 FROM scarlett_agent_versions WHERE "agentId"=$1),1)"#.to_owned(),
    ];
    values.extend(config_exprs);
    values.extend(["$3::jsonb".into(), "$4".into(), "now()".into()]);
    format!(
        "INSERT INTO scarlett_agent_versions ({}) VALUES ({}) \
         RETURNING id, CASE WHEN $5 THEN to_jsonb(scarlett_agent_versions.*) END",
        columns.join(","),
        values.join(","),
    )
});

#[derive(Debug, thiserror::Error)]
enum WriteError {
    #[error("agent not found")]
    MissingAgent,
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
            WriteError::Database(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error".into(),
            ),
        };
        response(status, message, headers)
    }
}

struct AgentWrite<'a> {
    tx: Transaction<'static, Postgres>,
    id: &'a str,
    active: Option<String>,
}

impl<'a> AgentWrite<'a> {
    async fn lock(pool: &PgPool, id: &'a str) -> Result<Self, WriteError> {
        let mut tx = pool.begin_with(BEGIN).await?;
        let row = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            r#"SELECT "activeVersionId", "authorId" FROM scarlett_agents WHERE id=$1 AND "authorId"=$2 FOR UPDATE"#,
        )
        .bind(id)
        .bind(LOCAL_USER_ID)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(WriteError::MissingAgent)?;
        Ok(Self {
            tx,
            id,
            active: row.0,
        })
    }

    async fn insert(pool: &PgPool, id: &'a str, body: &Value) -> Result<Self, WriteError> {
        let mut tx = pool.begin_with(BEGIN).await?;
        let visibility = body
            .get("visibility")
            .and_then(Value::as_str)
            .map_or("private", |value| value);
        let inserted = sqlx::query(
            r#"INSERT INTO scarlett_agents
               (id,status,"authorId",visibility,metadata,"favoriteCount","createdAt","updatedAt")
               VALUES ($1,'draft',$2,$3,$4,0,now(),now()) ON CONFLICT (id) DO NOTHING"#,
        )
        .bind(id)
        .bind(LOCAL_USER_ID)
        .bind(visibility)
        .bind(body.get("metadata"))
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(WriteError::DuplicateAgent);
        }
        Ok(Self {
            tx,
            id,
            active: None,
        })
    }

    async fn resolved(&mut self, status: &str) -> Result<Value, sqlx::Error> {
        resolve(&mut *self.tx, self.id, status, None)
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
            r#"SELECT EXISTS (SELECT 1 FROM scarlett_agent_versions WHERE id=$1 AND "agentId"<>$2)"#,
        )
        .bind(version_id)
        .bind(self.id)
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
            r#"SELECT "versionNumber" FROM scarlett_agent_versions WHERE "agentId"=$1 AND id=$2"#,
        )
        .bind(self.id)
        .bind(version_id)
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
               WHERE id=$1 AND ("activeVersionId" IS DISTINCT FROM $2 OR status IS DISTINCT FROM 'published')"#,
        )
        .bind(self.id)
        .bind(version_id)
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
            r#"DELETE FROM scarlett_agent_versions WHERE "agentId"=$1 AND id=$2 RETURNING "versionNumber""#,
        )
        .bind(self.id)
        .bind(version_id)
        .fetch_optional(&mut *self.tx)
        .await?;
        self.version_result(version_id, deleted).await
    }

    async fn restore(&mut self, version_id: &str) -> Result<Value, WriteError> {
        let source: Option<(i32, Value, Value)> = sqlx::query_as(
            r#"SELECT v."versionNumber", to_jsonb(v),
                      (SELECT to_jsonb(latest) FROM scarlett_agent_versions latest
                       WHERE latest."agentId"=$1 ORDER BY latest."versionNumber" DESC LIMIT 1)
               FROM scarlett_agent_versions v WHERE v."agentId"=$1 AND v.id=$2"#,
        )
        .bind(self.id)
        .bind(version_id)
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

    async fn finish(self, value: Value) -> Result<Value, WriteError> {
        self.tx.commit().await?;
        Ok(value)
    }
}

pub(super) async fn create(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let body = match read_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    create_from_body(pool, &body, headers).await
}

pub(super) async fn create_from_body(pool: &PgPool, body: &Value, headers: &HeaderMap) -> Response {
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
    let provider_issues = match super::model_provider_issues(pool, body).await {
        Ok(issues) => issues,
        Err(_) => {
            return super::response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !provider_issues.is_empty() {
        return super::invalid_issues(provider_issues, headers);
    }
    let id = body.get("id").and_then(Value::as_str).map_or_else(
        || {
            name.to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("-")
        },
        str::to_owned,
    );
    if id.is_empty() {
        return response(
            StatusCode::BAD_REQUEST,
            "Could not derive agent ID from name. Please provide an explicit id.",
            headers,
        );
    }
    Target::Agent.reply(create_agent(pool, &id, body).await, &id, headers)
}

async fn create_agent(pool: &PgPool, id: &str, body: &Value) -> Result<Value, WriteError> {
    let mut writer = AgentWrite::insert(pool, id, body).await?;
    let changed = CONFIG.iter().map(|field| json!(field)).collect();
    let (version_id, _) = writer
        .insert_version(body, Some("Initial version"), Value::Array(changed), false)
        .await?;
    let status = if body.get("autoPublish").and_then(Value::as_bool) == Some(false) {
        "draft"
    } else {
        writer.publish(&version_id).await?;
        "published"
    };
    let value = writer.resolved(status).await?;
    writer.finish(value).await
}

pub(super) async fn update(
    pool: &PgPool,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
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
    let provider_issues = match super::model_provider_issues(pool, &body).await {
        Ok(issues) => issues,
        Err(_) => {
            return super::response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !provider_issues.is_empty() {
        return super::invalid_issues(provider_issues, headers);
    }
    super::normalize_patch_change_message(&mut body);
    Target::Agent.reply(update_agent(pool, id, &body).await, id, headers)
}

async fn update_agent(pool: &PgPool, id: &str, body: &Value) -> Result<Value, WriteError> {
    let mut writer = AgentWrite::lock(pool, id).await?;
    let config = writer.resolved("draft").await?;
    patch_locked(writer, config, body).await
}

pub(super) async fn edit_model_list(
    pool: &PgPool,
    id: &str,
    headers: &HeaderMap,
    edit: impl FnOnce(&mut [Value]) -> Result<(), Response>,
) -> Result<(Option<String>, Value), Response> {
    let failure = |error| Target::Agent.reply(Err(error), id, headers);
    let mut writer = AgentWrite::lock(pool, id).await.map_err(failure)?;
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
    let mut patch = Value::Object(Default::default());
    patch["modelList"] = Value::Array(list);
    let mut updated = patch_locked(writer, config, &patch)
        .await
        .map_err(failure)?;
    Ok((
        updated["activeVersionId"].as_str().map(str::to_owned),
        updated["modelList"].take(),
    ))
}

async fn patch_locked(
    mut writer: AgentWrite<'_>,
    mut config: Value,
    body: &Value,
) -> Result<Value, WriteError> {
    let id = writer.id;
    let original_metadata = config.get("metadata").cloned();
    let metadata_config = config
        .as_object_mut()
        .and_then(|record| record.remove("metadata"));
    let metadata_patch = body.get("metadata").and_then(Value::as_object);
    let metadata = metadata_patch.map(|patch| {
        let mut metadata = match metadata_config {
            Some(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        metadata.extend(
            patch
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        Value::Object(metadata)
    });
    let metadata_changed = metadata
        .as_ref()
        .is_some_and(|metadata| original_metadata.as_ref() != Some(metadata));
    let fields: Vec<_> = CONFIG
        .iter()
        .filter(|field| {
            body.get(**field)
                .is_some_and(|value| config.get(**field) != Some(value))
        })
        .map(|field| json!(field))
        .collect();
    if metadata_changed {
        let updated =
            sqlx::query(r#"UPDATE scarlett_agents SET metadata=$2,"updatedAt"=now() WHERE id=$1"#)
                .bind(id)
                .bind(metadata.as_ref().ok_or(sqlx::Error::RowNotFound)?)
                .execute(&mut *writer.tx)
                .await?;
        if updated.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound.into());
        }
    } else if !fields.is_empty() {
        let updated = sqlx::query(r#"UPDATE scarlett_agents SET "updatedAt"=now() WHERE id=$1"#)
            .bind(id)
            .execute(&mut *writer.tx)
            .await?;
        if updated.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound.into());
        }
    }
    if !fields.is_empty() {
        if let (Some(current), Some(patch)) = (config.as_object_mut(), body.as_object()) {
            current.extend(
                patch
                    .iter()
                    .filter(|(field, _)| CONFIG.contains(&field.as_str()))
                    .map(|(field, value)| (field.clone(), value.clone())),
            );
        }
        let (version_id, _) = writer
            .insert_version(
                &config,
                body.get("changeMessage").and_then(Value::as_str),
                Value::Array(fields),
                false,
            )
            .await?;
        if body.get("autoPublish").and_then(Value::as_bool) == Some(true) {
            writer.publish(&version_id).await?;
        }
    }
    let value = writer.resolved("draft").await?;
    writer.finish(value).await
}

pub(super) async fn agent_delete(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    Target::Agent.reply(delete_agent(pool, id).await, id, headers)
}

async fn delete_agent(pool: &PgPool, id: &str) -> Result<Value, WriteError> {
    let mut tx = pool.begin_with(BEGIN).await?;
    let deleted = sqlx::query("DELETE FROM scarlett_agents WHERE id=$1 AND \"authorId\"=$2")
        .bind(id)
        .bind(LOCAL_USER_ID)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() != 1 {
        return Err(WriteError::MissingAgent);
    }
    let dependents = super::referencing_dependents(&mut *tx, id).await?;
    if !dependents.is_empty() {
        return Err(WriteError::ReferencedBy(
            dependents
                .into_iter()
                .map(|dependent| json!({"id": dependent.id, "name": dependent.name}))
                .collect(),
        ));
    }
    sqlx::query(r#"DELETE FROM scarlett_favorites WHERE "entityType"='agent' AND "entityId"=$1"#)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(r#"DELETE FROM scarlett_agent_versions WHERE "agentId"=$1"#)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(json!({"success":true,"message":format!("Agent {id} deleted successfully")}))
}

async fn create_version(
    pool: &PgPool,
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
    let writer = match AgentWrite::lock(pool, id).await {
        Ok(writer) => writer,
        Err(error) => return Target::Versions.reply(Err(error), id, headers),
    };
    Target::Versions.reply(append_draft(writer, &body).await, id, headers)
}

async fn append_draft(mut writer: AgentWrite<'_>, body: &Value) -> Result<Value, WriteError> {
    let config = writer.resolved("draft").await?;
    let value = writer
        .insert_snapshot(
            &config,
            body.get("changeMessage").and_then(Value::as_str),
            json!([]),
        )
        .await?;
    writer.finish(value).await
}

pub(super) enum VersionMutation<'a> {
    Create,
    Existing(&'a str, VersionAction),
}

impl<'a> VersionMutation<'a> {
    pub(super) fn route(method: &Method, segments: &[&'a str]) -> Option<Self> {
        let (version, action) = match (method.as_str(), segments) {
            ("POST", [_, "versions"]) => return Some(Self::Create),
            ("POST", [_, "versions", version, "activate"]) => (version, VersionAction::Activate),
            ("POST", [_, "versions", version, "restore"]) => (version, VersionAction::Restore),
            ("DELETE", [_, "versions", version]) => (version, VersionAction::Delete),
            _ => return None,
        };
        Some(Self::Existing(version, action))
    }

    pub(super) async fn handle(
        self,
        pool: &PgPool,
        id: &str,
        request: Request,
        headers: &HeaderMap,
    ) -> Response {
        let Self::Existing(raw_version_id, action) = self else {
            return create_version(pool, id, request, headers).await;
        };
        let version_id = hono_param(raw_version_id);
        Target::Versions.reply(
            change_version(pool, id, &version_id, action).await,
            id,
            headers,
        )
    }
}

pub(super) enum VersionAction {
    Activate,
    Restore,
    Delete,
}

async fn change_version(
    pool: &PgPool,
    id: &str,
    version_id: &str,
    action: VersionAction,
) -> Result<Value, WriteError> {
    let mut writer = AgentWrite::lock(pool, id).await?;
    let value = match action {
        VersionAction::Activate => {
            let number = writer.version_number(version_id).await?;
            writer.publish(version_id).await?;
            json!({"success":true,"message":format!("Version {number} is now active"),"activeVersionId":version_id})
        }
        VersionAction::Restore => writer.restore(version_id).await?,
        VersionAction::Delete => {
            let number = writer.delete_version(version_id).await?;
            json!({"success":true,"message":format!("Version {number} deleted successfully")})
        }
    };
    writer.finish(value).await
}
