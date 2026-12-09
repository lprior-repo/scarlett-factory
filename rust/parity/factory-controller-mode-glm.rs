use serde_json::{Map, Value, json};
pub const MODE_ID_KEY: &str = "currentModeId";
pub const MODEL_ID_KEY: &str = "currentModelId";
pub const MODEL_PERSISTENCE_VERSION_KEY: &str = "modelPersistenceVersion";
const LEGACY_PREFIX: &str = "modeModelId_";
const SINGLE_MODEL_VERSION: i64 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeSwitchError {
    ModeNotFound(String),
    Persistence(String),
}

impl std::fmt::Display for ModeSwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModeNotFound(mode_id) => write!(f, "Mode not found: {mode_id}"),
            Self::Persistence(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ModeSwitchError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeId<'a>(&'a str);

impl ModeId<'_> {
    #[must_use]
    pub const fn as_str(&self) -> &str {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChanged {
    pub mode_id: String,
    pub previous_mode_id: String,
}

impl ModeChanged {
    #[must_use]
    pub fn to_event(&self) -> Value {
        json!({"type":"mode_changed","modeId":self.mode_id,"previousModeId":self.previous_mode_id})
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    Undefined,
    Null,
    Number,
    Boolean,
    String,
    Array,
    Object,
}

impl Received {
    const fn kind(self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null => "null",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
        }
    }
}

#[must_use]
const fn received(value: Option<&Value>) -> Received {
    match value {
        None => Received::Undefined,
        Some(Value::Null) => Received::Null,
        Some(Value::Bool(_)) => Received::Boolean,
        Some(Value::Number(_)) => Received::Number,
        Some(Value::Array(_)) => Received::Array,
        Some(Value::String(_)) => Received::String,
        Some(Value::Object(_)) => Received::Object,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRejection {
    NotAnObject(Received),
    ModeId(Received),
}

impl BodyRejection {
    #[must_use]
    pub fn to_json(&self) -> Value {
        let (field, expected, received) = match self {
            Self::NotAnObject(received) => ("root", "object", *received),
            Self::ModeId(received) => ("modeId", "string", *received),
        };
        json!({"error":"Invalid request body","issues":[{
            "field":field,
            "message":format!("Invalid input: expected {expected}, received {}", received.kind())
        }]})
    }
}

pub fn parse_mode_body(body: Option<&Value>) -> Result<ModeId<'_>, BodyRejection> {
    let Some(Value::Object(object)) = body else {
        return Err(BodyRejection::NotAnObject(received(body)));
    };
    match object.get("modeId") {
        Some(Value::String(mode_id)) => Ok(ModeId(mode_id)),
        other => Err(BodyRejection::ModeId(received(other))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeCatalog {
    ids: &'static [&'static str],
}

impl ModeCatalog {
    #[must_use]
    pub const fn new(ids: &'static [&'static str]) -> Self {
        Self { ids }
    }

    #[must_use]
    pub fn contains(&self, mode_id: &str) -> bool {
        self.ids.contains(&mode_id)
    }

    #[must_use]
    pub const fn ids(&self) -> &'static [&'static str] {
        self.ids
    }
}

pub const CODE_MODES: ModeCatalog = ModeCatalog::new(&["build"]);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchDecision {
    Reject(ModeSwitchError),
    Emit(ModeChanged),
}

#[must_use]
pub fn switch_decision(
    catalog: ModeCatalog,
    mode_id: &str,
    active: Option<&str>,
) -> SwitchDecision {
    if !catalog.contains(mode_id) {
        return SwitchDecision::Reject(ModeSwitchError::ModeNotFound(mode_id.to_owned()));
    }
    SwitchDecision::Emit(ModeChanged {
        mode_id: mode_id.to_owned(),
        previous_mode_id: active.unwrap_or_default().to_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreSource {
    CurrentModelId,
    LegacyModeKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRestore {
    pub model_id: String,
    pub source: RestoreSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataWrite {
    Set(String, Value),
    Remove(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedModelSelection {
    pub restored: Option<ModelRestore>,
    pub writes: Vec<MetadataWrite>,
}

pub fn migrate_persisted_model_selection(
    metadata: &Value,
    active_mode_id: &str,
    valid_mode_ids: &[&str],
) -> PersistedModelSelection {
    let empty = Map::new();
    let object = metadata.as_object().unwrap_or(&empty);
    let current_model_id = string_at(object, MODEL_ID_KEY);
    let legacy_key_mode = string_at(object, MODE_ID_KEY)
        .filter(|mode_id| valid_mode_ids.is_empty() || valid_mode_ids.contains(&mode_id.as_str()))
        .unwrap_or_else(|| active_mode_id.to_owned());
    let legacy_model_id = string_at(object, &format!("{LEGACY_PREFIX}{legacy_key_mode}"));
    let legacy_keys = object
        .keys()
        .filter(|key| key.starts_with(LEGACY_PREFIX))
        .cloned()
        .collect::<Vec<_>>();
    let persistence_version = object
        .get(MODEL_PERSISTENCE_VERSION_KEY)
        .and_then(Value::as_i64);
    let is_newer_format = persistence_version.is_some_and(|version| version > SINGLE_MODEL_VERSION);
    let is_single_model_format =
        persistence_version == Some(SINGLE_MODEL_VERSION) || is_newer_format;
    let (model_id, source) = match &legacy_model_id {
        Some(legacy) if !is_single_model_format => {
            (Some(legacy.clone()), RestoreSource::LegacyModeKey)
        }
        _ => (current_model_id, RestoreSource::CurrentModelId),
    };
    let restored = model_id.as_deref().map(|model_id| ModelRestore {
        model_id: model_id.to_owned(),
        source,
    });
    let writes = migration_writes(
        is_newer_format,
        is_single_model_format,
        model_id.as_deref(),
        &legacy_keys,
    );
    PersistedModelSelection { restored, writes }
}

fn migration_writes(
    is_newer_format: bool,
    is_single_model_format: bool,
    model_id: Option<&str>,
    legacy_keys: &[String],
) -> Vec<MetadataWrite> {
    if is_newer_format || (is_single_model_format && legacy_keys.is_empty()) {
        return Vec::new();
    }
    if model_id.is_none() && legacy_keys.is_empty() {
        return Vec::new();
    }
    let mut writes = Vec::with_capacity(legacy_keys.len().saturating_add(2));
    if let Some(model_id) = model_id {
        writes.push(MetadataWrite::Set(MODEL_ID_KEY.to_owned(), json!(model_id)));
    }
    writes.extend(
        legacy_keys
            .iter()
            .map(|key| MetadataWrite::Remove(key.clone())),
    );
    writes.push(MetadataWrite::Set(
        MODEL_PERSISTENCE_VERSION_KEY.to_owned(),
        json!(SINGLE_MODEL_VERSION),
    ));
    writes
}

fn string_at(object: &Map<String, Value>, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_owned)
}

#[derive(Debug, thiserror::Error)]
pub enum SeamError {
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error("Thread {0} not found")]
    ThreadNotFound(String),
}

pub trait ModePersistence {
    type Error: std::fmt::Display + Send + Sync + 'static;

    fn missing_thread(thread_id: &str) -> Self::Error;

    fn read_metadata(
        &mut self,
        thread_id: &str,
        resource_id: &str,
    ) -> impl Future<Output = Result<Option<Value>, Self::Error>> + Send;

    fn apply_writes(
        &mut self,
        thread_id: &str,
        resource_id: &str,
        writes: &[MetadataWrite],
    ) -> impl Future<Output = Result<Value, Self::Error>> + Send;

    fn persist_mode(
        &mut self,
        thread_id: &str,
        resource_id: &str,
        mode_id: &str,
    ) -> impl Future<Output = Result<Value, Self::Error>> + Send;
}

pub async fn resume_model<M: ModePersistence>(
    store: &mut M,
    thread_id: &str,
    resource_id: &str,
    catalog: ModeCatalog,
    default_mode_id: &str,
) -> Result<Option<ModelRestore>, M::Error> {
    let Some(metadata) = store.read_metadata(thread_id, resource_id).await? else {
        return Err(M::missing_thread(thread_id));
    };
    let saved_mode_id = metadata
        .get(MODE_ID_KEY)
        .and_then(Value::as_str)
        .filter(|mode_id| catalog.contains(mode_id));
    let selection = migrate_persisted_model_selection(
        &metadata,
        saved_mode_id.unwrap_or(default_mode_id),
        catalog.ids(),
    );
    if !selection.writes.is_empty() {
        store
            .apply_writes(thread_id, resource_id, &selection.writes)
            .await?;
    }
    Ok(selection.restored)
}

pub async fn switch_mode<M: ModePersistence>(
    store: &mut M,
    thread_id: &str,
    resource_id: &str,
    catalog: ModeCatalog,
    active_mode_id: Option<&str>,
    mode_id: &str,
    emit: impl FnOnce(ModeChanged),
) -> Result<Value, ModeSwitchError> {
    let SwitchDecision::Emit(event) = switch_decision(catalog, mode_id, active_mode_id) else {
        return Err(ModeSwitchError::ModeNotFound(mode_id.to_owned()));
    };
    emit(event);
    store
        .persist_mode(thread_id, resource_id, mode_id)
        .await
        .map_err(|error| ModeSwitchError::Persistence(error.to_string()))
}

pub struct ThreadMetadataStore<'a> {
    pub pool: &'a sqlx::PgPool,
}

impl ModePersistence for ThreadMetadataStore<'_> {
    type Error = SeamError;

    fn missing_thread(thread_id: &str) -> Self::Error {
        SeamError::ThreadNotFound(thread_id.to_owned())
    }

    async fn read_metadata(
        &mut self,
        thread_id: &str,
        resource_id: &str,
    ) -> Result<Option<Value>, Self::Error> {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT metadata FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .fetch_optional(self.pool)
        .await
        .map_err(SeamError::Store)
    }

    async fn apply_writes(
        &mut self,
        thread_id: &str,
        resource_id: &str,
        writes: &[MetadataWrite],
    ) -> Result<Value, Self::Error> {
        let set = writes
            .iter()
            .filter_map(|write| match write {
                MetadataWrite::Set(key, value) => Some((key.clone(), value.clone())),
                MetadataWrite::Remove(_) => None,
            })
            .collect::<Map<String, Value>>();
        let remove = writes
            .iter()
            .filter_map(|write| match write {
                MetadataWrite::Set(..) => None,
                MetadataWrite::Remove(key) => Some(key.clone()),
            })
            .collect::<Vec<String>>();
        let metadata = sqlx::query_scalar::<_, Value>(
            r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at),
            merged AS (SELECT COALESCE(metadata, '{}'::jsonb) || $3::jsonb AS value
                       FROM mastra_threads WHERE id = $1 AND "resourceId" = $2 FOR UPDATE),
            pruned AS (SELECT value - $4::text[] AS value FROM merged)
            UPDATE mastra_threads SET metadata = pruned.value,
                "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at
            FROM stamp, pruned WHERE id = $1 AND "resourceId" = $2 RETURNING metadata"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .bind(Value::Object(set))
        .bind(&remove[..])
        .fetch_optional(self.pool)
        .await
        .map_err(SeamError::Store)?
        .ok_or_else(|| SeamError::ThreadNotFound(thread_id.to_owned()))?;
        Ok(metadata)
    }

    async fn persist_mode(
        &mut self,
        thread_id: &str,
        resource_id: &str,
        mode_id: &str,
    ) -> Result<Value, Self::Error> {
        self.apply_writes(
            thread_id,
            resource_id,
            &[MetadataWrite::Set(MODE_ID_KEY.to_owned(), json!(mode_id))],
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::{
        CODE_MODES, MetadataWrite, ModeSwitchError, SwitchDecision, ThreadMetadataStore,
        migrate_persisted_model_selection, parse_mode_body, resume_model, switch_decision,
        switch_mode,
    };

    #[derive(Deserialize)]
    struct MigrationCase {
        id: String,
        before: Value,
        after: Value,
    }

    #[derive(Deserialize)]
    struct ResponseCase {
        name: String,
        status: u16,
        body: Value,
    }

    fn applies(metadata: &Value, writes: &[MetadataWrite]) -> Value {
        let next = writes.iter().fold(
            metadata.as_object().cloned().unwrap_or_default(),
            |mut next, write| {
                match write {
                    MetadataWrite::Set(key, value) => {
                        next.insert(key.clone(), value.clone());
                    }
                    MetadataWrite::Remove(key) => {
                        next.remove(key);
                    }
                }
                next
            },
        );
        Value::Object(next)
    }

    fn migration_cases() -> Result<Vec<MigrationCase>, Box<dyn Error>> {
        Ok(serde_json::from_str(include_str!(
            "factory-controller-mode-glm-migration.json"
        ))?)
    }

    fn response_cases() -> Result<Vec<ResponseCase>, Box<dyn Error>> {
        #[derive(Deserialize)]
        struct Responses {
            requests: Vec<ResponseCase>,
        }
        Ok(serde_json::from_str::<Responses>(include_str!(
            "factory-controller-mode-glm-responses.json"
        ))?
        .requests)
    }

    fn request_body(name: &str) -> Result<Value, Box<dyn Error>> {
        let body = match name {
            "mode_live_build"
            | "mode_stream_same_mode"
            | "mode_full_stream_switch"
            | "mode_unknown_field_kept" => json!({"modeId":"build"}),
            "mode_unknown_on_live" => json!({"modeId":"plan"}),
            "mode_after_stream_unknown" => json!({"modeId":"wat"}),
            "mode_empty_mode_id" => json!({"modeId":""}),
            "mode_missing_mode_id" => json!({}),
            "mode_number_mode_id" => json!({"modeId":7}),
            "mode_null_mode_id" => json!({"modeId":null}),
            "mode_array_mode_id" => json!({"modeId":["build"]}),
            "mode_array_body" => json!(["build"]),
            other => return Err(format!("unmapped original case {other}").into()),
        };
        Ok(body)
    }

    #[test]
    fn migration_matches_original_thread_rows() -> Result<(), Box<dyn Error>> {
        let cases = migration_cases()?;
        assert_eq!(cases.len(), 9);
        for case in cases {
            let active_mode = case
                .before
                .get("currentModeId")
                .and_then(Value::as_str)
                .filter(|mode| CODE_MODES.contains(mode))
                .unwrap_or("build");
            let selection =
                migrate_persisted_model_selection(&case.before, active_mode, CODE_MODES.ids());
            assert_eq!(
                applies(&case.before, &selection.writes),
                case.after,
                "thread {}",
                case.id
            );
        }
        Ok(())
    }

    #[test]
    fn migration_restores_the_model_the_original_resolved() -> Result<(), Box<dyn Error>> {
        let cases = migration_cases()?;
        let restore = |id: &str| {
            cases.iter().find(|case| case.id == id).map(|case| {
                migrate_persisted_model_selection(&case.before, "build", CODE_MODES.ids()).restored
            })
        };
        assert_eq!(
            restore("modeglm-legacy-only-mode-key")
                .flatten()
                .map(|restore| restore.model_id),
            Some("synthetic/only-mode-key".to_owned())
        );
        assert_eq!(restore("modeglm-legacy-other-mode-key").flatten(), None);
        assert_eq!(restore("modeglm-empty-metadata").flatten(), None);
        assert_eq!(
            restore("modeglm-legacy-stale-mode")
                .flatten()
                .map(|restore| restore.model_id),
            Some("create-time".to_owned())
        );
        assert!(restore("modeglm-absent").is_none());
        Ok(())
    }

    #[test]
    fn responses_match_original() -> Result<(), Box<dyn Error>> {
        let cases = response_cases()?;
        assert_eq!(cases.len(), 16);
        for case in cases.iter().filter(|case| {
            !matches!(
                case.name.as_str(),
                "mode_absent_session"
                    | "mode_foreign_thread"
                    | "mode_unknown_controller"
                    | "mode_removed_query_scope"
            )
        }) {
            let request = request_body(&case.name)?;
            let actual = match parse_mode_body(Some(&request)) {
                Err(rejection) => (400, rejection.to_json()),
                Ok(mode) => match switch_decision(CODE_MODES, mode.as_str(), Some("build")) {
                    SwitchDecision::Reject(error) => (500, json!({"error":error.to_string()})),
                    SwitchDecision::Emit(event) => {
                        assert_eq!(
                            event.to_event(),
                            json!({"type":"mode_changed","modeId":"build","previousModeId":"build"}),
                            "{}",
                            case.name
                        );
                        (200, json!({"ok":true}))
                    }
                },
            };
            assert_eq!(
                (case.status, &case.body),
                (actual.0, &actual.1),
                "{}",
                case.name
            );
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires SCARLETT_MODE_GLM_TEST_URL pointing at a disposable PostgreSQL"]
    async fn store_replays_original_thread_rows() -> Result<(), Box<dyn Error>> {
        let url = std::env::var("SCARLETT_MODE_GLM_TEST_URL")?;
        let pool = sqlx::PgPool::connect(&url).await?;
        for case in migration_cases()? {
            let id = case.id.as_str();
            sqlx::query(
                r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata)
                VALUES ($1, $2, '', $3) ON CONFLICT (id) DO UPDATE SET metadata = EXCLUDED.metadata"#,
            )
            .bind(id)
            .bind(id)
            .bind(&case.before)
            .execute(&pool)
            .await?;
            let mut store = ThreadMetadataStore { pool: &pool };
            resume_model(&mut store, id, id, CODE_MODES, "build").await?;
            let stored = sqlx::query_scalar::<_, Value>(
                r#"SELECT metadata FROM mastra_threads WHERE id = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(stored, case.after, "thread {id}");
            let foreign =
                resume_model(&mut store, id, "foreign-synthetic", CODE_MODES, "build").await;
            assert!(
                foreign.is_err(),
                "thread {id} must not be reachable under another resource"
            );
        }
        sqlx::query("DELETE FROM mastra_threads WHERE id = ANY($1)")
            .bind(
                migration_cases()?
                    .iter()
                    .map(|case| case.id.clone())
                    .collect::<Vec<String>>(),
            )
            .execute(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires SCARLETT_MODE_GLM_TEST_URL pointing at a disposable PostgreSQL"]
    async fn switch_persists_in_original_order_and_stays_scoped() -> Result<(), Box<dyn Error>> {
        let url = std::env::var("SCARLETT_MODE_GLM_TEST_URL")?;
        let pool = sqlx::PgPool::connect(&url).await?;
        let id = "modeglm-switch";
        let before = json!({"currentModeId":"build","ownerId":"synthetic"});
        sqlx::query(
            r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata)
            VALUES ($1, 'r1', '', $2) ON CONFLICT (id) DO UPDATE SET metadata = EXCLUDED.metadata"#,
        )
        .bind(id)
        .bind(&before)
        .execute(&pool)
        .await?;
        let mut store = ThreadMetadataStore { pool: &pool };

        let mut emitted = Vec::new();
        let metadata = switch_mode(
            &mut store,
            id,
            "r1",
            CODE_MODES,
            Some("build"),
            "build",
            |event| emitted.push(event.to_event()),
        )
        .await?;
        assert_eq!(
            metadata,
            json!({"currentModeId":"build","ownerId":"synthetic"})
        );
        assert_eq!(
            emitted,
            vec![json!({"type":"mode_changed","modeId":"build","previousModeId":"build"})]
        );

        let rejected = switch_mode(
            &mut store,
            id,
            "r1",
            CODE_MODES,
            Some("build"),
            "plan",
            |_| emitted.push(Value::Null),
        )
        .await;
        assert!(
            matches!(&rejected, Err(ModeSwitchError::ModeNotFound(mode)) if mode == "plan"),
            "an unknown mode must be rejected"
        );
        assert_eq!(emitted.len(), 1, "a rejected switch must emit nothing");

        let foreign = switch_mode(
            &mut store,
            id,
            "other-resource",
            CODE_MODES,
            Some("build"),
            "build",
            |_| {},
        )
        .await;
        assert!(
            matches!(&foreign, Err(ModeSwitchError::Persistence(message)) if message == "Thread modeglm-switch not found"),
            "another resource's thread must not be written"
        );
        let stored =
            sqlx::query_scalar::<_, Value>(r#"SELECT metadata FROM mastra_threads WHERE id = $1"#)
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            stored,
            json!({"currentModeId":"build","ownerId":"synthetic"})
        );
        sqlx::query("DELETE FROM mastra_threads WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }
}
