use std::{sync::Arc, time::Duration};

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{Extensions, StatusCode},
    response::{IntoResponse, Response},
};
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::units::{
    ProjectReads,
    contract::{ApiPrincipal, ProjectScope, agent_api::stored_scope::StoredScope},
};

type Reply = Result<Json<Value>, Response>;

#[derive(Clone, Default)]
pub(super) struct Registry(Option<Arc<Slack>>);

struct Slack {
    client: reqwest::Client,
    endpoint: String,
}

impl Registry {
    pub(super) fn configured() -> Self {
        if !matches!(std::env::var("SCARLETT_SLACK_ENABLED").as_deref(), Ok("true" | "1")) {
            return Self::default();
        }
        match Self::slack("https://slack.com/api".into()) {
            Ok(registry) => registry,
            Err(error) => {
                tracing::error!(%error, "Cannot initialize Slack channel client");
                Self::default()
            }
        }
    }

    pub(super) fn slack(endpoint: String) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()?;
        Ok(Self(Some(Arc::new(Slack { client, endpoint }))))
    }

    pub(super) fn platforms(&self) -> Value {
        if self.0.is_none() {
            return json!([]);
        }
        json!([{"id":"slack", "name":"Slack", "isConfigured":true,
            "connectOptionsSchema": {"type":"object", "required":["botToken"],
                "properties":{"botToken":{"type":"string", "writeOnly":true}}}}])
    }
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}

fn storage_error<E>(_: E) -> Response {
    failure(StatusCode::INTERNAL_SERVER_ERROR, "Channel installation storage failed")
}

fn upstream_error<E>(_: E) -> Response {
    failure(StatusCode::BAD_GATEWAY, "Slack did not confirm the installation state")
}

impl Slack {
    async fn call(&self, method: &str, token: &str) -> Result<bool, Response> {
        let mut response = self.client.post(format!("{}/{method}", self.endpoint))
            .bearer_auth(token)
            .send().await.map_err(upstream_error)?;
        if !response.status().is_success() {
            return Err(upstream_error(()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(upstream_error)? {
            if bytes.len().saturating_add(chunk.len()) > 65536 {
                return Err(upstream_error(()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(upstream_error)?;
        match body["ok"].as_bool() {
            Some(true) if method == "auth.revoke" && body["revoked"] == true => Ok(false),
            Some(true) if method == "auth.test" && body["bot_id"].is_string() => Ok(true),
            Some(false) if matches!(body["error"].as_str(),
                Some("invalid_auth" | "token_revoked" | "account_inactive" | "token_expired")) => Ok(false),
            _ => Err(upstream_error(())),
        }
    }
}

pub(super) struct Channel {
    slack: Arc<Slack>,
    storage: ProjectReads,
    project: ProjectScope,
    principal: ApiPrincipal,
}

impl Channel {
    pub(super) fn resolve(registry: &Registry, platform: &str, ext: &Extensions) -> Result<Self, Response> {
        let Some(slack) = registry.0.as_ref().filter(|_| platform == "slack") else {
            let available = if registry.0.is_some() { "slack" } else { "none" };
            return Err(failure(StatusCode::NOT_FOUND,
                &format!("Channel {platform:?} is not registered. Available: {available}")));
        };
        let (Some(principal), Some(project)) = (ext.get::<ApiPrincipal>(), ext.get::<ProjectScope>()) else {
            return Err(failure(StatusCode::UNAUTHORIZED, "Project authorization required"));
        };
        if principal.org_id() != project.org_id() || !principal.allows_project(project.project_id()) {
            return Err(failure(StatusCode::NOT_FOUND, "Project not found"));
        }
        let storage = ext.get::<ProjectReads>().ok_or_else(|| storage_error(()))?;
        Ok(Self { slack: Arc::clone(slack), storage: storage.clone(),
            project: project.clone(), principal: principal.clone() })
    }

    pub(super) async fn connect(&self, agent: &str, options: &Value) -> Reply {
        let token = options["botToken"].as_str()
            .filter(|token| token.starts_with("xoxb-") && token.len() <= 4096 && !token.contains(char::is_whitespace))
            .ok_or_else(|| failure(StatusCode::BAD_REQUEST, "Slack requires options.botToken"))?;
        let user = self.principal.user_id();
        let scope = StoredScope::new(self.project.org_id(), self.project.project_id(), user);
        if agent.is_empty() || agent.len() > 256 || super::agent_card::published_agent(
            &self.storage, &scope, user, agent,
        ).await.map_err(storage_error)?.is_none() {
            return Err(failure(StatusCode::NOT_FOUND, "Agent not found"));
        }
        let id = Uuid::new_v4().to_string();
        let secret = self.storage.sandbox_env_key.encrypt(&json!({"id":id,"token":token}))
            .map_err(storage_error)?;
        let data = json!({"orgId":self.project.org_id(), "projectId":self.project.project_id(),
            "credential":secret});
        let fingerprint = hex::encode(Sha256::digest(token.as_bytes()));
        if !self.slack.call("auth.test", token).await? {
            return Err(failure(StatusCode::BAD_REQUEST, "Slack rejected the bot token"));
        }
        self.insert(&id, agent, &data, &fingerprint).await?;
        Ok(Json(json!({"type":"immediate", "installationId":id})))
    }

    async fn insert(
        &self, id: &str, agent: &str, data: &Value, fingerprint: &str,
    ) -> Result<(), Response> {
        let mut tx = self.storage.pool.begin().await.map_err(storage_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("slack:{}:{agent}", self.project.project_id()))
            .execute(&mut *tx).await.map_err(storage_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 1))")
            .bind(fingerprint).execute(&mut *tx).await.map_err(storage_error)?;
        let inserted = sqlx::query(r#"INSERT INTO scarlett_channel_installations
            (id, platform, "agentId", status, data, "configHash", "createdAt", "updatedAt")
            SELECT $1, 'slack', $2, 'active', $3::jsonb, $4, now(), now()
            WHERE NOT EXISTS (SELECT 1 FROM scarlett_channel_installations
                WHERE platform='slack' AND ("configHash"=$4 OR ("agentId"=$2
                AND data->>'projectId'=$3::jsonb->>'projectId' AND data->>'orgId'=$3::jsonb->>'orgId')))"#)
            .bind(id).bind(agent).bind(data).bind(fingerprint)
            .execute(&mut *tx).await.map_err(storage_error)?;
        if inserted.rows_affected() == 0 {
            return Err(failure(StatusCode::CONFLICT, "Slack installation already exists"));
        }
        tx.commit().await.map_err(storage_error)
    }

    pub(super) async fn send(&self, agent: &str, body: &Value) -> Reply {
        let channel = body["channel"].as_str().filter(|v| !v.trim().is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
            .ok_or_else(|| failure(StatusCode::BAD_REQUEST, "Channel is required"))?;
        let text = body["text"].as_str().filter(|v| !v.is_empty() && v.len() <= 40000)
            .ok_or_else(|| failure(StatusCode::BAD_REQUEST, "Message text is required"))?;
        let thread = match body.get("threadTs") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control) => Some(value.as_str()),
            _ => return Err(failure(StatusCode::BAD_REQUEST, "Invalid thread timestamp")),
        };
        let mut tx = self.storage.pool.begin().await.map_err(storage_error)?;
        let row = sqlx::query_as::<_, (String, String)>(r#"SELECT id, data->>'credential'
            FROM scarlett_channel_installations WHERE platform='slack' AND "agentId"=$1
            AND status='active' AND data->>'projectId'=$2 AND data->>'orgId'=$3 FOR UPDATE"#)
            .bind(agent).bind(self.project.project_id().to_string()).bind(self.project.org_id())
            .fetch_optional(&mut *tx).await.map_err(storage_error)?;
        let (id, credential) = row.ok_or_else(|| failure(StatusCode::NOT_FOUND, "Channel installation not found"))?;
        let secret = self.storage.sandbox_env_key.decrypt(&credential).map_err(storage_error)?;
        let token = secret["token"].as_str().filter(|_| secret["id"] == id)
            .ok_or_else(|| storage_error(()))?;
        let mut payload = json!({"channel":channel,"text":text});
        if let Some(thread) = thread {
            payload["thread_ts"] = json!(thread);
        }
        let mut response = self.slack.client.post(format!("{}/chat.postMessage", self.slack.endpoint))
            .bearer_auth(token).json(&payload).send().await.map_err(upstream_error)?;
        if !response.status().is_success() { return Err(upstream_error(())); }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(upstream_error)? {
            if bytes.len().saturating_add(chunk.len()) > 65536 { return Err(upstream_error(())); }
            bytes.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&bytes).map_err(upstream_error)?;
        let timestamp = result["ts"].as_str().filter(|_| result["ok"] == true)
            .ok_or_else(|| upstream_error(()))?;
        tx.commit().await.map_err(storage_error)?;
        Ok(Json(json!({"channel":channel,"timestamp":timestamp})))
    }

    async fn refresh(&self, agent: &str, disconnect: bool) -> Reply {
        let project = self.project.project_id().to_string();
        let target = if disconnect {
            let id = sqlx::query_scalar::<_, String>(r#"UPDATE scarlett_channel_installations SET status='disconnecting'
                WHERE platform='slack' AND "agentId"=$1 AND data->>'projectId'=$2
                AND data->>'orgId'=$3 AND status IN ('active', 'disconnecting') RETURNING id"#)
                .bind(agent).bind(&project).bind(self.project.org_id())
                .fetch_optional(&self.storage.pool).await.map_err(storage_error)?;
            Some(id.ok_or_else(|| failure(StatusCode::NOT_FOUND, "Channel installation not found"))?)
        } else { None };
        let mut tx = self.storage.pool.begin().await.map_err(storage_error)?;
        let row = sqlx::query_as::<_, (String, String, String)>(r#"SELECT id, data->>'credential', status
            FROM scarlett_channel_installations WHERE platform='slack' AND "agentId"=$1
            AND data->>'projectId'=$2 AND data->>'orgId'=$3
            AND ($4::text IS NULL OR id=$4) FOR UPDATE"#)
            .bind(agent).bind(&project).bind(self.project.org_id()).bind(&target)
            .fetch_optional(&mut *tx).await.map_err(storage_error)?;
        let Some((id, credential, status)) = row else {
            return if disconnect {
                Err(failure(StatusCode::NOT_FOUND, "Channel installation not found"))
            } else { Ok(Json(Value::Null)) };
        };
        let secret = self.storage.sandbox_env_key.decrypt(&credential).map_err(storage_error)?;
        let token = secret["token"].as_str().filter(|_| secret["id"] == id)
            .ok_or_else(|| storage_error(()))?;
        let method = if disconnect || status == "disconnecting" { "auth.revoke" } else { "auth.test" };
        if self.slack.call(method, token).await? {
            return Ok(Json(json!({"id":id,"agentId":agent,"platform":"slack","status":"active"})));
        }
        sqlx::query("DELETE FROM scarlett_channel_installations WHERE id=$1 AND platform='slack'
            AND data->>'projectId'=$2 AND data->>'orgId'=$3")
            .bind(id).bind(project).bind(self.project.org_id())
            .execute(&mut *tx).await.map_err(storage_error)?;
        tx.commit().await.map_err(storage_error)?;
        Ok(Json(if disconnect { json!({"success":true}) } else { Value::Null }))
    }
}

pub(super) async fn list(State(registry): State<Registry>, Path(platform): Path<String>, request: Request) -> Reply {
    let channel = Channel::resolve(&registry, &platform, request.extensions())?;
    let rows = sqlx::query_scalar::<_, Value>(r#"SELECT jsonb_build_object('id',id,'agentId',"agentId",
        'platform',platform,'status',status,'installedAt',COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC'))
        FROM scarlett_channel_installations WHERE platform='slack'
        AND data->>'projectId'=$1 AND data->>'orgId'=$2 ORDER BY "agentId", id LIMIT 1001"#)
        .bind(channel.project.project_id().to_string()).bind(channel.project.org_id())
        .fetch_all(&channel.storage.pool).await.map_err(storage_error)?;
    if rows.len() > 1000 {
        return Err(failure(StatusCode::INSUFFICIENT_STORAGE, "Channel installation list exceeds limit"));
    }
    Ok(Json(Value::Array(rows)))
}

pub(super) async fn reconcile(
    State(registry): State<Registry>, Path((platform, agent)): Path<(String, String)>, request: Request,
) -> Reply {
    Channel::resolve(&registry, &platform, request.extensions())?.refresh(&agent, false).await
}

pub(super) async fn disconnect(
    State(registry): State<Registry>, Path((platform, agent)): Path<(String, String)>, request: Request,
) -> Reply {
    Channel::resolve(&registry, &platform, request.extensions())?.refresh(&agent, true).await
}
