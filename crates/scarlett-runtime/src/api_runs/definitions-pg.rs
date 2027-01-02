use std::future::Future;
use std::pin::Pin;

use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::definitions::{
    CreatedRun, DefinitionError, PreparedDefinition, Principal, RunDefinitions, RunIntent,
    StoredDefinition, Ulid, decode_definition, get_in, store_definition,
};
use super::versions::ProjectScope;
use super::{ApiRunError, Identity, Parent, Scope, Start};

impl StoredDefinition {
    pub(crate) fn created_run(&self) -> CreatedRun {
        let definition = PreparedDefinition {
            run_id: self.run_id,
            workflow_version_id: self.workflow_version_id,
            workflow_name: self.workflow_name.clone(),
            workflow_slug: self.workflow_slug.clone(),
            entrypoint: self.entrypoint.clone(),
            source: self.source.clone(),
            graph_name: self.graph_name.clone(),
            node_count: self.node_count,
            edge_count: self.edge_count,
            title: self.title.clone(),
            goal: self.goal.clone(),
            target: self.target.clone(),
            environment_id: self.environment_id.clone(),
            parent_id: self.parent_id,
            labels: self.labels.clone(),
            models: self.models.clone(),
        };
        CreatedRun::submitted(&definition, self.created_by.clone(), self.created_at)
    }
}

#[derive(Clone)]
pub struct PgRunDefinitions {
    pool: PgPool,
}

impl PgRunDefinitions {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn context_of(definition: &PreparedDefinition, intent: &RunIntent) -> Value {
    let workflow = scarlett_flow::yaml_guard::parse(&definition.source).ok();
    let root = workflow.as_ref().map(|document| &document.value);
    let goal = intent.goal.as_deref().or_else(|| {
        root.and_then(|value| value.get("goal")).and_then(Value::as_str)
    });
    let pull_request = root.and_then(|value| value.get("pull_request"))
        .filter(|value| value.is_object() && value.get("enabled").and_then(Value::as_bool) != Some(false));
    json!({
        "goal": goal,
        "pull_request": pull_request,
        "target": definition.target,
        "environment_id": definition.environment_id,
        "args": intent.args,
        "manifest_settings": intent.manifest_settings,
    })
}

fn settings_of(definition: &PreparedDefinition) -> Value {
    json!({
        "workflow_version_id": definition.workflow_version_id.to_string(),
        "workflow_name": definition.workflow_name,
        "workflow_slug": definition.workflow_slug,
        "entrypoint": definition.entrypoint,
        "graph_name": definition.graph_name,
        "node_count": definition.node_count,
        "edge_count": definition.edge_count,
        "title": definition.title,
        "target": definition.target,
    })
}

pub(crate) fn start_of(definition: &PreparedDefinition, intent: &RunIntent) -> Start {
    Start {
        identity: Identity::Ulid(definition.run_id.0),
        source: definition.source.clone(),
        context: context_of(definition, intent),
        title: definition.title.clone(),
        parent: definition.parent_id.map(|id| Parent::Ulid(id.0)),
        labels: json!(definition.labels),
        settings: settings_of(definition),
        alias: None,
    }
}

pub(crate) fn digest_of(definition: &PreparedDefinition, intent: &RunIntent) -> [u8; 32] {
    super::store::request_digest(
        &start_of(definition, intent),
        "ulid",
        &definition.run_id.to_string(),
    )
}

fn run_error(error: ApiRunError, definition: &PreparedDefinition) -> DefinitionError {
    match error {
        ApiRunError::Invalid(field) => DefinitionError::UnusableVersion(
            definition.workflow_version_id,
            format!("run start rejected its {field}"),
        ),
        ApiRunError::TooLarge(field) => DefinitionError::UnusableVersion(
            definition.workflow_version_id,
            format!("run {field} exceeds the run store limit"),
        ),
        ApiRunError::NotFound => {
            DefinitionError::ParentNotFound(definition.parent_id.unwrap_or(definition.run_id))
        }
        ApiRunError::Conflict => DefinitionError::AlreadyExists(definition.run_id),
        ApiRunError::Cycle => {
            DefinitionError::InvalidParent("Parent link would create a cycle.".to_owned())
        }
        ApiRunError::Database(reason) => DefinitionError::Database(sqlx::Error::Protocol(reason)),
        ApiRunError::Unavailable(reason) => {
            DefinitionError::IntegrationUnavailable(reason.to_owned())
        }
        other => DefinitionError::RunPort(format!("run start failed: {other}")),
    }
}

struct NativeRow {
    digest: Vec<u8>,
}

struct PendingRow {
    digest: Option<Vec<u8>>,
    started: bool,
}

async fn native_row(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    run_id: Ulid,
) -> Result<Option<NativeRow>, DefinitionError> {
    let row = sqlx::query(
        "SELECT request_digest FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project().to_string())
    .bind(super::ulid_to_uuid(run_id.0))
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        Ok(NativeRow {
            digest: row.try_get("request_digest")?,
        })
    })
    .transpose()
}

async fn pending_row(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    run_id: Ulid,
) -> Result<Option<PendingRow>, DefinitionError> {
    let row = sqlx::query(
        "SELECT request_digest, started_at IS NOT NULL AS started
         FROM public.scarlett_api_run_definitions
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id.to_string())
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        Ok(PendingRow {
            digest: row.try_get("request_digest")?,
            started: row.try_get("started")?,
        })
    })
    .transpose()
}

async fn mark_started_in(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    run_id: Ulid,
    digest: &[u8; 32],
) -> Result<bool, DefinitionError> {
    let result = sqlx::query(
        "UPDATE public.scarlett_api_run_definitions d
         SET native_run_id = n.run_id, started_at = n.created_at
         FROM public.scarlett_api_runs n
         WHERE d.org = $1 AND d.project_id = $2 AND d.run_id = $3
           AND n.org = d.org AND n.project_id = d.project_id::text AND n.run_id = $4
           AND n.request_digest = $5 AND d.request_digest = $5
           AND d.started_at IS NULL",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id.to_string())
    .bind(super::ulid_to_uuid(run_id.0))
    .bind(digest.as_slice())
    .execute(connection)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn recover_native_in(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    run_id: Ulid,
    digest: &[u8; 32],
    native: NativeRow,
) -> Result<StoredDefinition, DefinitionError> {
    if native.digest.as_slice() != digest.as_slice() {
        return Err(DefinitionError::AlreadyExists(run_id));
    }
    let pending = pending_row(connection, scope, run_id)
        .await?
        .ok_or(DefinitionError::AlreadyExists(run_id))?;
    if pending.digest.as_deref() != Some(digest.as_slice()) {
        return Err(DefinitionError::AlreadyExists(run_id));
    }
    if pending.started {
        return get_in(connection, scope, run_id).await;
    }
    if mark_started_in(connection, scope, run_id, digest).await? {
        return get_in(connection, scope, run_id).await;
    }
    match get_in(connection, scope, run_id).await {
        Err(DefinitionError::NotFound(_)) => Err(DefinitionError::AlreadyExists(run_id)),
        result => result,
    }
}

pub(crate) async fn start_native_run(
    pool: &PgPool,
    scope: &ProjectScope,
    definition: &PreparedDefinition,
    intent: &RunIntent,
    principal: &Principal,
) -> Result<StoredDefinition, DefinitionError> {
    let mut transaction = pool.begin().await?;
    let stored =
        start_native_run_in(&mut transaction, scope, definition, intent, principal).await?;
    transaction.commit().await?;
    Ok(stored)
}

pub(crate) async fn start_native_run_in(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &ProjectScope,
    definition: &PreparedDefinition,
    intent: &RunIntent,
    principal: &Principal,
) -> Result<StoredDefinition, DefinitionError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!(
            "{}:{}:{run_id}",
            scope.org(),
            scope.project(),
            run_id = definition.run_id
        ))
        .execute(&mut **transaction)
        .await?;
    let digest = digest_of(definition, intent);
    let run_scope = Scope::new(scope.org(), scope.project().to_string())
        .map_err(|error| DefinitionError::RunPort(error.to_string()))?;
    if let Some(native) = native_row(&mut **transaction, scope, definition.run_id).await? {
        return recover_native_in(
            &mut **transaction,
            scope,
            definition.run_id,
            &digest,
            native,
        )
        .await;
    }
    store_definition(&mut **transaction, scope, definition, principal, &digest).await?;
    super::store::accept_in(
        &mut *transaction,
        &run_scope,
        start_of(definition, intent),
        Some(principal),
    )
    .await
    .map_err(|error| run_error(error, definition))?;
    super::versions::freeze_bundle_in(
        transaction,
        scope,
        super::ulid_to_uuid(definition.run_id.0),
        definition.workflow_version_id,
    )
    .await?;
    if !mark_started_in(&mut **transaction, scope, definition.run_id, &digest).await? {
        return Err(DefinitionError::AlreadyExists(definition.run_id));
    }
    get_in(&mut **transaction, scope, definition.run_id).await
}

const RECONCILE_BATCH: i64 = 256;

pub async fn reconcile_interrupted(pool: &PgPool) -> Result<u64, DefinitionError> {
    reconcile_scoped(pool, None).await
}

pub(crate) async fn reconcile_scoped(
    pool: &PgPool,
    org: Option<&str>,
) -> Result<u64, DefinitionError> {
    let malformed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_api_run_definitions d
         WHERE d.started_at IS NULL
           AND ($1::text IS NULL OR d.org = $1)
           AND d.run_id !~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'",
    )
    .bind(org)
    .fetch_one(pool)
    .await?;
    if malformed > 0 {
        tracing::warn!(
            malformed,
            org = org.unwrap_or("*"),
            "skipping malformed API run definition ids during reconciliation"
        );
    }
    let mut resolved = 0_u64;
    loop {
        let mut transaction = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind("scarlett-api-run-definition-reconcile")
            .execute(&mut *transaction)
            .await?;
        let linked = sqlx::query(
            "WITH candidates AS (
                 SELECT d.org, d.project_id, d.run_id
                 FROM public.scarlett_api_run_definitions d
                 WHERE d.started_at IS NULL
                   AND ($2::text IS NULL OR d.org = $2)
                   AND CASE
                       WHEN d.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
                       THEN public.scarlett_api_run_admission_ulid_uuid(d.run_id)
                   END IS NOT NULL
                   AND EXISTS (
                       SELECT 1 FROM public.scarlett_api_runs n
                       WHERE n.org = d.org AND n.project_id = d.project_id::text
                         AND n.run_id = CASE
                             WHEN d.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
                             THEN public.scarlett_api_run_admission_ulid_uuid(d.run_id)
                         END
                   )
                 ORDER BY d.created_at, d.run_id
                 LIMIT $1
                 FOR UPDATE OF d SKIP LOCKED
             ), finished AS (
                 UPDATE public.scarlett_api_run_definitions d
                 SET native_run_id = n.run_id,
                     started_at = n.created_at,
                     request_digest = COALESCE(d.request_digest, n.request_digest)
                 FROM public.scarlett_api_runs n, candidates c
                 WHERE d.org = c.org AND d.project_id = c.project_id AND d.run_id = c.run_id
                   AND n.org = d.org AND n.project_id = d.project_id::text
                   AND n.run_id = CASE
                       WHEN c.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
                       THEN public.scarlett_api_run_admission_ulid_uuid(c.run_id)
                   END
                 RETURNING d.run_id,
                           d.request_digest IS DISTINCT FROM n.request_digest AS digest_mismatch
             )
             SELECT run_id, digest_mismatch FROM finished",
        )
        .bind(RECONCILE_BATCH)
        .bind(org)
        .fetch_all(&mut *transaction)
        .await?;
        for row in &linked {
            let run_id: String = row.try_get("run_id")?;
            if row.try_get("digest_mismatch")? {
                tracing::warn!(%run_id, "native run request digest differs from definition");
            }
        }
        let repaired = i64::try_from(linked.len()).unwrap_or(i64::MAX);
        let removed = sqlx::query(
            "WITH candidates AS (
                 SELECT d.org, d.project_id, d.run_id
                 FROM public.scarlett_api_run_definitions d
                 WHERE d.started_at IS NULL
                   AND d.created_at < now() - interval '1 hour'
                   AND ($2::text IS NULL OR d.org = $2)
                   AND CASE
                       WHEN d.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
                       THEN public.scarlett_api_run_admission_ulid_uuid(d.run_id)
                   END IS NOT NULL
                   AND NOT EXISTS (
                       SELECT 1 FROM public.scarlett_api_runs n
                       WHERE n.org = d.org AND n.project_id = d.project_id::text
                         AND n.run_id = CASE
                             WHEN d.run_id ~* '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'
                             THEN public.scarlett_api_run_admission_ulid_uuid(d.run_id)
                         END
                   )
                 ORDER BY d.created_at, d.run_id
                 LIMIT $1
                 FOR UPDATE OF d SKIP LOCKED
             ), removed AS (
                 DELETE FROM public.scarlett_api_run_definitions d
                 USING candidates c
                 WHERE d.org = c.org AND d.project_id = c.project_id AND d.run_id = c.run_id
                 RETURNING d.run_id
             )
             SELECT count(*) FROM removed",
        )
        .bind(RECONCILE_BATCH)
        .bind(org)
        .fetch_one(&mut *transaction)
        .await?
        .try_get::<i64, _>(0)?;
        let changed = repaired + removed;
        transaction.commit().await?;
        resolved += u64::try_from(changed).unwrap_or(u64::MAX);
        if changed == 0 {
            return Ok(resolved);
        }
    }
}

impl RunDefinitions for PgRunDefinitions {
    fn create<'a>(
        &'a self,
        scope: ProjectScope,
        definition: PreparedDefinition,
        intent: RunIntent,
        principal: Principal,
    ) -> Pin<Box<dyn Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>> {
        Box::pin(async move {
            let stored =
                start_native_run(&self.pool, &scope, &definition, &intent, &principal).await?;
            Ok(stored.created_run())
        })
    }

    fn runs<'a>(
        &'a self,
        scope: ProjectScope,
        workflow_slug: String,
        limit: usize,
        offset: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send + 'a>>
    {
        Box::pin(async move {
            let limit = limit.clamp(1, 100);
            let rows = sqlx::query(
                "SELECT d.run_id, d.workflow_version_id, d.workflow_name, d.workflow_slug,
                        d.entrypoint, d.source, d.graph_name, d.node_count, d.edge_count,
                        d.title, d.goal, d.target, d.environment_id, d.parent_id, d.labels,
                        d.models, d.created_by, EXTRACT(EPOCH FROM d.created_at)::BIGINT AS created_at,
                        (SELECT count(*) FROM public.scarlett_api_run_definitions c
                         WHERE c.org = d.org AND c.project_id = d.project_id
                           AND c.parent_id = d.run_id AND c.started_at IS NOT NULL
                           AND EXISTS (SELECT 1 FROM public.scarlett_api_runs cn
                                       WHERE cn.org = c.org AND cn.project_id = c.project_id::text
                                         AND cn.run_id = c.native_run_id
                                         AND cn.request_digest = c.request_digest)) AS children_count
                 FROM public.scarlett_api_run_definitions d
                 WHERE d.org = $1 AND d.project_id = $2 AND d.workflow_slug = $3
                   AND d.started_at IS NOT NULL
                   AND EXISTS (SELECT 1 FROM public.scarlett_api_runs n
                               WHERE n.org = d.org AND n.project_id = d.project_id::text
                                 AND n.run_id = d.native_run_id
                                 AND n.request_digest = d.request_digest)
                 ORDER BY d.created_at DESC, d.run_id DESC
                 LIMIT $4 OFFSET $5",
            )
            .bind(scope.org())
            .bind(scope.project())
            .bind(workflow_slug)
            .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
            .bind(i64::try_from(offset).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
            let has_more = rows.len() > limit;
            let runs = rows
                .into_iter()
                .take(limit)
                .map(|row| {
                    let children_count = row.try_get::<i64, _>("children_count")?;
                    let definition = decode_definition(row)?;
                    let mut run = definition.created_run();
                    run.children_count = u64::try_from(children_count).unwrap_or(u64::MAX);
                    Ok(run)
                })
                .collect::<Result<Vec<_>, DefinitionError>>()?;
            Ok((runs, has_more))
        })
    }
}
