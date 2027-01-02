use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use scarlett_runtime::memory::om::{
    config::{MIN_OBSERVATION_THRESHOLD, StoredOmRecord},
    error::OmError,
    message::{OmMessage, count_message, count_messages, get_unobserved_messages},
    observation_groups::observation_context_chunks,
    record::ObservationalMemoryRecord,
    status::{StatusInput, om_status_part},
    thresholds::{Threshold, calculate_dynamic_threshold, get_max_threshold},
};
use scarlett_runtime::observation::observe::thread_metadata::get_thread_om_metadata;
use scarlett_runtime::pg::{
    memory_api::MemoryScope,
    om_lifecycle::{
        OmLifecycleError, SystemClock, set_pending_message_tokens,
        set_pending_message_tokens_tenant_scoped_in,
    },
    om_record::{
        InitializeInput, OmRecordError, get_observational_memory,
        get_observational_memory_tenant_scoped, initialize_observational_memory,
        initialize_observational_memory_tenant_scoped_in,
    },
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::super::super::agent_lifecycle_runtime::Claim;
use super::super::{RigHttp, observer_commit, observer_provider};
use super::Run;
use scarlett_runtime::observation::observe::request::text_request_for_messages;
use scarlett_runtime::turn::provider::WireRequest;
use serde_json::json;

static CONFIG: LazyLock<Result<Value, serde_json::Error>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/memory-observer-config.json"
    )))
});

#[derive(Debug, thiserror::Error)]
pub(in super::super) enum Error {
    #[error(transparent)]
    Provider(#[from] scarlett_runtime::turn::FactoryError),
    #[error(transparent)]
    Commit(#[from] observer_commit::CommitError),
    #[error("the agent run id could not be claimed")]
    Claim(Box<axum::response::Response>),
    #[error("invalid Factory observational-memory configuration")]
    Config,
    #[error("observational memory record does not belong to the thread resource")]
    Scope,
    #[error("invalid stored message in observational-memory history")]
    History,
    #[error(transparent)]
    Record(#[from] OmRecordError),
    #[error(transparent)]
    Status(#[from] OmError),
    #[error(transparent)]
    Write(#[from] OmLifecycleError),
    #[error(transparent)]
    Memory(#[from] scarlett_runtime::pg::scarlett_memory::MemoryError),
    #[error(transparent)]
    Settings(#[from] scarlett_runtime::pg::memory_settings::MemorySettingsError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub(in super::super) struct Prepared {
    pub(super) status: Option<Value>,
    scope: MemoryScope,
    record_id: String,
    pending_tokens: i64,
    lease: super::super::super::agent_subscribe::lease::ThreadLease,
}

impl Prepared {
    pub(in super::super) fn advance(
        &mut self,
        status: &mut Value,
        parts: &[Value],
    ) -> Result<(), Error> {
        let message = OmMessage {
            id: String::new(),
            role: "assistant".into(),
            message_type: None,
            created_at_ms: None,
            content: serde_json::json!({"parts":parts}),
        };
        let tokens = self.pending_tokens + count_message(&message)?;
        status["data"]["windows"]["active"]["messages"]["tokens"] = tokens.into();
        status["data"]["stepNumber"] =
            (status["data"]["stepNumber"].as_u64().unwrap_or_default() + 1).into();
        Ok(())
    }

    pub(super) async fn commit_in(&self, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<(), Error> {
        super::super::super::agent_subscribe::lease::renew_in(tx, &self.lease).await?;
        set_pending_message_tokens_tenant_scoped_in(
            tx,
            &self.scope,
            &SystemClock,
            &self.record_id,
            self.pending_tokens as f64,
        )
        .await?;
        Ok(())
    }
}

pub(super) async fn context(
    pool: &PgPool,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    stored: Option<&Value>,
) -> Result<Vec<String>, Error> {
    let Some(record) =
        get_observational_memory_tenant_scoped(pool, scope, Some(thread), resource).await?
    else {
        return Ok(Vec::new());
    };
    if record.resource_id != resource || record.thread_id.as_deref() != Some(thread) {
        return Err(Error::Scope);
    }
    if stored.is_none() || record.active_observations.is_empty() {
        return Ok(Vec::new());
    }
    let mut sections: Vec<_> = observation_context_chunks(&record.active_observations)
        .into_iter()
        .map(|chunk| format!("<observations>\n{chunk}\n</observations>"))
        .collect();
    if let Some(metadata) = get_thread_om_metadata(stored.and_then(|row| row.get("metadata"))) {
        for (key, tag) in [
            ("currentTask", "current-task"),
            ("suggestedResponse", "suggested-response"),
        ] {
            if let Some(text) = metadata
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                sections.push(format!("<{tag}>\n{text}\n</{tag}>"));
            }
        }
    }
    Ok(sections)
}

pub(super) async fn scoped_config(
    pool: &PgPool,
    auth: &super::RequestAuth,
    resource: &str,
) -> Result<Option<Value>, Error> {
    let key = if resource == auth.user_id {
        std::borrow::Cow::Borrowed(auth.user_id.as_str())
    } else if super::super::super::projects::is_uuid(resource)
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1::uuid AND org_id = $2)",
        )
        .bind(resource)
        .bind(&auth.org_id)
        .fetch_one(pool)
        .await?
    {
        format!("factory-project:{resource}").into()
    } else {
        return Ok(None);
    };
    let stored =
        scarlett_runtime::pg::memory_settings::get_record(pool, &auth.org_id, &key).await?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let defaults = CONFIG.as_ref().map_err(|_| Error::Config)?;
    Ok(with_stored_settings(
        defaults,
        &StoredOmRecord::from_json(Some(&stored)),
    ))
}

fn with_stored_settings(defaults: &Value, stored: &StoredOmRecord) -> Option<Value> {
    let observer_model_id = stored
        .observer_model_id
        .as_deref()
        .filter(|model_id| !model_id.is_empty());
    if observer_model_id.is_none()
        && stored.observation_threshold.is_none()
        && stored.reflection_threshold.is_none()
    {
        return None;
    }
    let mut config = defaults.clone();
    if let Some(model_id) = observer_model_id {
        config["observerModelId"] = json!(model_id);
    }
    if let Some(tokens) = stored.observation_threshold {
        let tokens = tokens.max(MIN_OBSERVATION_THRESHOLD);
        config["observation"]["messageTokens"] = json!(tokens);
        config["observation"]["bufferTokens"] = json!((tokens / 5.0).floor());
        config["observation"]["blockAfter"] = json!(tokens * 2.0);
    }
    if let Some(tokens) = stored.reflection_threshold {
        config["reflection"]["observationTokens"] = json!(tokens);
        config["reflection"]["blockAfter"] = json!((tokens * 1.1).round());
    }
    Some(config)
}

pub(super) async fn prepare(
    pool: &PgPool,
    run: &mut Run,
    now: DateTime<Utc>,
    http: &RigHttp,
    wire: &WireRequest,
    claim: &mut Claim<'_>,
) -> Result<Prepared, Error> {
    let defaults = CONFIG.as_ref().map_err(|_| Error::Config)?;
    let config = run.observer_config.as_ref().unwrap_or(defaults);
    let lease = claim.lease().ok_or(Error::Scope)?;
    let mut tx = pool.begin().await?;
    super::super::super::agent_subscribe::lease::renew_in(&mut tx, &lease).await?;
    let mut record =
        get_or_create(&mut tx, &run.scope, &run.thread, &run.resource, now, config).await?;
    tx.commit().await?;
    if record.resource_id != run.resource || record.thread_id.as_deref() != Some(&run.thread) {
        return Err(Error::Scope);
    }
    let mut messages = run
        .history
        .iter()
        .map(history_message)
        .collect::<Result<Vec<_>, _>>()?;
    messages.extend(run.input_rows(now).filter(|(input, _, _)| input.remember).map(|(input, at, content)| OmMessage {
        id: input.id.clone(),
        role: input.role.clone(),
        message_type: None,
        created_at_ms: Some(at.timestamp_millis()),
        content,
    }));
    let pending = get_unobserved_messages(&messages, &record, false);
    let mut pending_tokens = count_messages(&pending)?;
    let mut status = status_input(config, &record, pending_tokens)?;
    let blocking = config["observation"]["blockAfter"]
        .as_f64()
        .ok_or(Error::Config)?;
    if pending_tokens as f64 >= blocking.max(status.threshold) {
        let batch: Vec<_> = pending
            .into_iter()
            .map(|entry| entry.into_owned())
            .collect();
        let request = text_request_for_messages(
            &batch,
            record.observed_timezone.as_deref(),
            config["observation"]["instruction"].as_str(),
            Some(&record.active_observations),
        )
        .ok_or(Error::History)?;
        claim
            .take()
            .await
            .map_err(|response| Error::Claim(Box::new(response)))?;
        let started = Utc::now();
        let codex_oauth = run
            .credential
            .as_ref()
            .is_some_and(|credential| credential.label.as_str() == "ChatGPT Plus/Pro");
        let model_id = observer_provider::observer_model_id(
            run.provider,
            &run.model_id,
            config["observerModelId"].as_str(),
            codex_oauth,
        );
        let output =
            observer_provider::observe(http, wire, run.provider, model_id.as_ref(), request)
                .await?;
        let lease = claim.lease().ok_or(Error::Scope)?;
        let mut tx = pool.begin().await?;
        super::super::super::agent_subscribe::lease::renew_in(&mut tx, &lease).await?;
        run.save_in(&mut tx, now, None).await?;
        let result = observer_commit::commit(
            &mut tx,
            &run.scope,
            &record,
            &batch,
            &output,
            Utc::now().timestamp_millis(),
        )
        .await?;
        claim.mark_memory_in(&mut tx).await?;
        tx.commit().await?;
        run.observation_parts = cycle_parts(&result, &run.thread, started, &status);
        record = result.record;
        let remaining = get_unobserved_messages(&messages, &record, false);
        pending_tokens = count_messages(&remaining)?;
        let ids: std::collections::HashSet<_> = remaining.iter().map(|m| m.id.as_str()).collect();
        run.history
            .retain(|row| row["id"].as_str().is_some_and(|id| ids.contains(id)));
        if let Some(input) = &mut run.incoming {
            input.inserted &= run.history.last().is_some_and(|m| {
                m["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("__temporal_"))
            });
            input.boundary = input
                .inserted
                .then(|| run.history.iter().rposition(|m| m["role"] == "assistant"))
                .flatten();
        }
        status = status_input(config, &record, pending_tokens)?;
    }
    let part = om_status_part(&record, Some(&run.thread), 0, &status)?;
    Ok(Prepared {
        status: Some(part),
        scope: run.scope.clone(),
        record_id: record.id,
        pending_tokens,
        lease: claim.lease().ok_or(Error::Scope)?,
    })
}

fn cycle_parts(
    result: &observer_commit::CommitResult,
    thread: &str,
    started: DateTime<Utc>,
    status: &StatusInput,
) -> Vec<Value> {
    let cycle = Uuid::new_v4().to_string();
    let completed = Utc::now();
    let start = json!({"type":"data-om-observation-start","data":{
        "cycleId":cycle,"operationType":"observation","startedAt":super::stamp(started).1,
        "tokensToObserve":status.pending_tokens,"recordId":result.record.id,"threadId":thread,
        "threadIds":[thread],"config":{"messageTokens":status.threshold as i64,
        "observationTokens":status.effective_observation_threshold as i64,"scope":"thread"}
    }});
    let mut end = json!({"type":"data-om-observation-end","data":{
        "cycleId":cycle,"operationType":"observation","completedAt":super::stamp(completed).1,
        "durationMs":(completed-started).num_milliseconds(),"tokensObserved":status.pending_tokens,
        "observationTokens":result.observation_tokens,"observations":result.observations,
        "recordId":result.record.id,"threadId":thread,"extractedValues":result.extracted_values
    }});
    if let Some(task) = &result.current_task {
        end["data"]["currentTask"] = task.as_str().into();
    }
    if let Some(suggestion) = &result.suggested_continuation {
        end["data"]["suggestedResponse"] = suggestion.as_str().into();
    }
    vec![start, end]
}

pub(in crate::units) async fn notification_pending_tokens(
    pool: &PgPool,
    thread: &str,
    resource: &str,
) -> Result<(), String> {
    let config = CONFIG
        .as_ref()
        .map_err(|_| "invalid Factory observational-memory configuration".to_owned())?;
    let now = Utc::now();
    let record = get_or_create_legacy(pool, thread, resource, now, config)
        .await
        .map_err(|error| error.to_string())?;
    if record.resource_id != resource {
        return Err(
            "observational memory record does not belong to the thread resource".to_owned(),
        );
    }
    let messages =
        scarlett_runtime::pg::scarlett_memory::unobserved_messages(pool, thread, resource)
            .await
            .map_err(|error| error.to_string())?
            .iter()
            .map(history_message)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
    let pending_tokens =
        pending_tokens_for_record(&messages, &record).map_err(|error| error.to_string())?;
    set_pending_message_tokens(pool, &SystemClock, &record.id, pending_tokens as f64)
        .await
        .map_err(|error| error.to_string())
}

async fn get_or_create_legacy(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    now: DateTime<Utc>,
    config: &Value,
) -> Result<ObservationalMemoryRecord, Error> {
    if let Some(record) = get_observational_memory(pool, Some(thread), resource).await? {
        return Ok(record);
    }
    let timezone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned());
    Ok(initialize_observational_memory(
        pool,
        InitializeInput {
            id: &Uuid::new_v4().to_string(),
            now_ms: now.timestamp_millis(),
            scope: "thread",
            thread_id: Some(thread),
            resource_id: resource,
            config,
            observed_timezone: Some(&timezone),
        },
    )
    .await?)
}

async fn get_or_create(
    tx: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    thread: &str,
    resource: &str,
    now: DateTime<Utc>,
    config: &Value,
) -> Result<ObservationalMemoryRecord, Error> {
    if let Some(record) =
        get_observational_memory_tenant_scoped(&mut *tx, scope, Some(thread), resource).await?
    {
        return Ok(record);
    }
    let timezone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned());
    Ok(initialize_observational_memory_tenant_scoped_in(
        &mut *tx,
        scope,
        InitializeInput {
            id: &Uuid::new_v4().to_string(),
            now_ms: now.timestamp_millis(),
            scope: "thread",
            thread_id: Some(thread),
            resource_id: resource,
            config,
            observed_timezone: Some(&timezone),
        },
    )
    .await?)
}

fn pending_tokens_for_record(
    messages: &[OmMessage],
    record: &ObservationalMemoryRecord,
) -> Result<i64, Error> {
    let unobserved = get_unobserved_messages(messages, record, false);
    Ok(count_messages(&unobserved)?)
}

fn history_message(message: &Value) -> Result<OmMessage, Error> {
    let id = message["id"].as_str().ok_or(Error::History)?;
    let role = message["role"].as_str().ok_or(Error::History)?;
    let created_at_ms = message["createdAt"]
        .as_str()
        .and_then(|instant| DateTime::parse_from_rfc3339(instant).ok())
        .map(|instant| instant.timestamp_millis());
    Ok(OmMessage {
        id: id.to_owned(),
        role: role.to_owned(),
        message_type: message["type"].as_str().map(str::to_owned),
        created_at_ms,
        content: message["content"].clone(),
    })
}

fn budget(value: &Value) -> Option<Threshold> {
    match value.as_f64() {
        Some(fixed) if fixed > 0.0 => Some(Threshold::Fixed(fixed)),
        Some(_) => None,
        None => Some(Threshold::Range {
            min: value["min"].as_f64()?,
            max: value["max"].as_f64()?,
        }),
    }
}

fn status_input(
    config: &Value,
    record: &ObservationalMemoryRecord,
    pending_tokens: i64,
) -> Result<StatusInput, Error> {
    let observation = &config["observation"];
    let reflection = &config["reflection"];
    let overrides = &record.config["_overrides"];
    let configured_messages = budget(&observation["messageTokens"]).ok_or(Error::Config)?;
    let configured_observations = budget(&reflection["observationTokens"]).ok_or(Error::Config)?;
    let buffer_floor = observation["bufferTokens"].as_f64().unwrap_or_default();
    let buffer_activation = observation["bufferActivation"].as_f64().unwrap_or(1.0);
    let message_tokens = budget(&overrides["observation"]["messageTokens"])
        .filter(|override_tokens| {
            let max = get_max_threshold(*override_tokens);
            max > buffer_floor && (buffer_activation < 1000.0 || max > buffer_activation)
        })
        .unwrap_or(configured_messages);
    let reflection_tokens =
        budget(&overrides["reflection"]["observationTokens"]).unwrap_or(configured_observations);
    let threshold =
        calculate_dynamic_threshold(message_tokens, record.observation_token_count as f64);
    let message_tokens_max = get_max_threshold(message_tokens);
    let effective_observation_threshold = match message_tokens {
        Threshold::Fixed(_) => get_max_threshold(reflection_tokens),
        Threshold::Range { .. } => (message_tokens_max - threshold).max(1000.0),
    };
    Ok(StatusInput {
        pending_tokens,
        threshold,
        effective_observation_threshold,
        current_observation_tokens: record.observation_token_count,
        buffer_activation,
        message_tokens_max,
    })
}

#[cfg(test)]
mod tests {

    use super::*;

    #[tokio::test]
    async fn takeover_refuses_stale_observer_commit() -> Result<(), Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let scope = MemoryScope::new("local", Uuid::new_v4());
        let lease = super::super::super::super::agent_subscribe::lease::acquire_scoped(
            &pool, Some((scope.org_id(), scope.project_id())), "code-agent", Some("resource"), "thread", "first",
        ).await.map_err(|_| "lease")?;
        let mut tx = pool.begin().await?;
        let record = get_or_create(&mut tx, &scope, "thread", "resource", Utc::now(), &json!({})).await?;
        tx.commit().await?;
        let prepared = Prepared { status: None, scope: scope.clone(), record_id: record.id.clone(), pending_tokens: 73, lease };
        sqlx::query("UPDATE public.scarlett_agent_thread_leases SET expires_at=now()-interval '1 second' WHERE org_id=$1 AND project_id=$2 AND thread_id=$3")
            .bind(scope.org_id()).bind(scope.project_id()).bind("thread").execute(&pool).await?;
        super::super::super::super::agent_subscribe::lease::acquire_scoped(
            &pool, Some((scope.org_id(), scope.project_id())), "code-agent", Some("resource"), "thread", "second",
        ).await.map_err(|_| "takeover")?;
        let mut tx = pool.begin().await?;
        assert!(prepared.commit_in(&mut tx).await.is_err());
        tx.rollback().await?;
        let current = get_observational_memory_tenant_scoped(&pool, &scope, Some("thread"), "resource")
            .await?.ok_or("record missing")?;
        assert_eq!(current.pending_message_tokens, record.pending_message_tokens);
        Ok(())
    }

    #[test]
    fn configured_thresholds_change_observation_and_reflection_windows()
    -> Result<(), Box<dyn std::error::Error>> {
        let defaults = CONFIG.as_ref().map_err(|_| Error::Config)?;
        let config = with_stored_settings(
            defaults,
            &StoredOmRecord {
                observation_threshold: Some(4_000.0),
                reflection_threshold: Some(13_000.0),
                ..StoredOmRecord::default()
            },
        )
        .ok_or("missing configuration override")?;
        assert_eq!(
            budget(&config["observation"]["messageTokens"]),
            Some(Threshold::Fixed(4_000.0))
        );
        assert_eq!(config["observation"]["blockAfter"].as_f64(), Some(8_000.0));
        assert_eq!(
            budget(&config["reflection"]["observationTokens"]),
            Some(Threshold::Fixed(13_000.0))
        );
        assert_eq!(config["observation"]["bufferTokens"].as_f64(), Some(800.0));
        assert!(with_stored_settings(defaults, &StoredOmRecord::default()).is_none());
        Ok(())
    }

    #[test]
    fn stored_observer_model_is_preserved_without_threshold_overrides()
    -> Result<(), Box<dyn std::error::Error>> {
        let defaults = CONFIG.as_ref().map_err(|_| Error::Config)?;
        let config = with_stored_settings(
            defaults,
            &StoredOmRecord {
                observer_model_id: Some("anthropic/claude-sonnet-4-5".to_owned()),
                ..StoredOmRecord::default()
            },
        )
        .ok_or("missing observer model configuration")?;
        assert_eq!(
            config["observerModelId"],
            json!("anthropic/claude-sonnet-4-5")
        );
        Ok(())
    }

    #[tokio::test]
    async fn observer_thresholds_use_only_personal_or_owned_project_settings()
    -> Result<(), Box<dyn std::error::Error>> {
        let fx = crate::units::observability_traces::delta_tests::fixture().await?;
        let auth = super::super::RequestAuth {
            org_id: "local".into(),
            user_id: "local".into(),
            project_id: None,
        };
        let project = "2a10cbb5-ce8b-47cf-b5c9-ea6d6aa63f07";
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Observer', now(), now())")
            .bind(project).execute(&fx.pool).await?;
        sqlx::query("INSERT INTO memory_settings (id, org_id, user_id, observation_threshold, created_at, updated_at) VALUES (gen_random_uuid(), 'local', 'local', 12000, now(), now()), (gen_random_uuid(), 'local', $1, 8000, now(), now()), (gen_random_uuid(), 'local', 'other', 6000, now(), now())")
            .bind(format!("factory-project:{project}")).execute(&fx.pool).await?;
        for (resource, tokens) in [("local", 12000.0), (project, 8000.0)] {
            let config = scoped_config(&fx.pool, &auth, resource)
                .await?
                .ok_or("expected thresholds")?;
            assert_eq!(
                config["observation"]["messageTokens"].as_f64(),
                Some(tokens)
            );
        }
        assert!(scoped_config(&fx.pool, &auth, "other").await?.is_none());
        sqlx::query("UPDATE projects SET org_id='foreign' WHERE id=$1::uuid")
            .bind(project)
            .execute(&fx.pool)
            .await?;
        assert!(scoped_config(&fx.pool, &auth, project).await?.is_none());
        Ok(())
    }
}
