//! PostgreSQL adapter for `public.memory_settings`, ported from
//! `storage/domains/memory-settings/base.js` (`toRecord`, `patchToColumns`, `get`, `patch`).
//!
//! `patch` writes only the knobs present in the patch (a JSON `null` writes SQL NULL, matching
//! the JavaScript `!== undefined` check). It is one `INSERT ... ON CONFLICT` statement against
//! the unique `(org_id, user_id)` index, so concurrent first writes cannot race.

use mastra_memory::om::config_routes::OmSettingsStore;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, postgres::PgRow};
use thiserror::Error;

const RECORD_COLUMNS: &str = r#"org_id, user_id, observer_model_id, reflector_model_id,
    observation_threshold, reflection_threshold, observe_attachments,
    to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
    to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated_at"#;

#[derive(Debug, Error)]
pub enum MemorySettingsError {
    #[error("PostgreSQL query failed for memory settings")]
    Database(#[from] sqlx::Error),
    #[error("memory settings patch field {0} has the wrong JSON type")]
    WrongType(&'static str),
}

/// Reads the user's row as the camelCase record `toRecord` returns, or `None` when absent.
pub async fn get_record(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
) -> Result<Option<Value>, MemorySettingsError> {
    let sql = format!(
        "SELECT {RECORD_COLUMNS} FROM public.memory_settings WHERE org_id = $1 AND user_id = $2"
    );
    let row = sqlx::query(&sql)
        .bind(org_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    row.as_ref()
        .map(record_from_row)
        .transpose()
        .map_err(Into::into)
}

/// Upserts the user's row with the present knobs of `patch` and returns the stored record.
pub async fn patch_record(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
    patch: &Map<String, Value>,
) -> Result<Value, MemorySettingsError> {
    let observer = text_knob(patch, "observerModelId")?;
    let reflector = text_knob(patch, "reflectorModelId")?;
    let observation = int_knob(patch, "observationThreshold")?;
    let reflection = int_knob(patch, "reflectionThreshold")?;
    let attachments = patch
        .get("observeAttachments")
        .filter(|value| !value.is_null())
        .cloned();
    let sql = format!(
        "INSERT INTO public.memory_settings
            (id, org_id, user_id, observer_model_id, reflector_model_id,
             observation_threshold, reflection_threshold, observe_attachments,
             created_at, updated_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, now(), now())
         ON CONFLICT (org_id, user_id) DO UPDATE SET
            observer_model_id = CASE WHEN $8 THEN EXCLUDED.observer_model_id
                                     ELSE memory_settings.observer_model_id END,
            reflector_model_id = CASE WHEN $9 THEN EXCLUDED.reflector_model_id
                                      ELSE memory_settings.reflector_model_id END,
            observation_threshold = CASE WHEN $10 THEN EXCLUDED.observation_threshold
                                         ELSE memory_settings.observation_threshold END,
            reflection_threshold = CASE WHEN $11 THEN EXCLUDED.reflection_threshold
                                        ELSE memory_settings.reflection_threshold END,
            observe_attachments = CASE WHEN $12 THEN EXCLUDED.observe_attachments
                                       ELSE memory_settings.observe_attachments END,
            updated_at = now()
         RETURNING {RECORD_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(org_id)
        .bind(user_id)
        .bind(observer.as_ref().and_then(Option::as_ref))
        .bind(reflector.as_ref().and_then(Option::as_ref))
        .bind(observation.as_ref().and_then(|knob| *knob))
        .bind(reflection.as_ref().and_then(|knob| *knob))
        .bind(attachments.as_ref())
        .bind(observer.is_some())
        .bind(reflector.is_some())
        .bind(observation.is_some())
        .bind(reflection.is_some())
        .bind(patch.contains_key("observeAttachments"))
        .fetch_one(pool)
        .await?;
    Ok(record_from_row(&row)?)
}

/// `Some(None)` for a JSON null, `Some(Some(text))` for a string, `None` when absent.
fn text_knob(
    patch: &Map<String, Value>,
    key: &'static str,
) -> Result<Option<Option<String>>, MemorySettingsError> {
    match patch.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(text)) => Ok(Some(Some(text.clone()))),
        Some(_) => Err(MemorySettingsError::WrongType(key)),
    }
}

/// `Some(None)` for a JSON null, `Some(Some(n))` for an integer, `None` when absent.
fn int_knob(
    patch: &Map<String, Value>,
    key: &'static str,
) -> Result<Option<Option<i32>>, MemorySettingsError> {
    match patch.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(value) => value
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map(|n| Some(Some(n)))
            .ok_or(MemorySettingsError::WrongType(key)),
    }
}

fn record_from_row(row: &PgRow) -> Result<Value, sqlx::Error> {
    Ok(json!({
        "orgId": row.try_get::<String, _>("org_id")?,
        "userId": row.try_get::<String, _>("user_id")?,
        "observerModelId": row.try_get::<Option<String>, _>("observer_model_id")?,
        "reflectorModelId": row.try_get::<Option<String>, _>("reflector_model_id")?,
        "observationThreshold": row.try_get::<Option<i32>, _>("observation_threshold")?,
        "reflectionThreshold": row.try_get::<Option<i32>, _>("reflection_threshold")?,
        "observeAttachments": row.try_get::<Option<Value>, _>("observe_attachments")?,
        "createdAt": row.try_get::<String, _>("created_at")?,
        "updatedAt": row.try_get::<String, _>("updated_at")?,
    }))
}

/// The synchronous `OmSettingsStore` the OM config routes consume, backed by PostgreSQL.
///
/// The routes run on a multi-threaded runtime worker, so each call blocks in place on `runtime`.
/// It must not be used from a `current_thread` runtime.
pub struct PgOmSettingsStore {
    pool: PgPool,
    runtime: tokio::runtime::Handle,
}

impl PgOmSettingsStore {
    pub fn new(pool: PgPool, runtime: tokio::runtime::Handle) -> Self {
        Self { pool, runtime }
    }

    fn block<T>(&self, future: impl Future<Output = T>) -> T {
        tokio::task::block_in_place(|| self.runtime.block_on(future))
    }
}

impl OmSettingsStore for PgOmSettingsStore {
    fn ensure_ready(&self) -> Result<(), String> {
        self.block(async {
            sqlx::query("SELECT 1 FROM public.memory_settings LIMIT 0")
                .execute(&self.pool)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }

    fn get(&self, org_id: &str, user_id: &str) -> Result<Option<Value>, String> {
        self.block(get_record(&self.pool, org_id, user_id))
            .map_err(|error| error.to_string())
    }

    fn patch(&self, org_id: &str, user_id: &str, patch: Map<String, Value>) -> Result<(), String> {
        self.block(patch_record(&self.pool, org_id, user_id, &patch))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}
