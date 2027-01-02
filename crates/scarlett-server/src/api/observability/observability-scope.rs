use axum::{extract::Request, http::StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use super::contract::{ApiError, ProjectScope, authorize_request};

pub(super) const PROJECT_HEADER: &str = "x-scarlett-project";
const MIGRATION: &str = concat!(
    "SELECT set_config('lock_timeout', '5s', true), set_config('statement_timeout', '300s', true);",
    include_str!("../../../../../migrations/0410-observability-project-scope.sql"),
    include_str!("../../../../../migrations/0460-observability-project-backfill.sql")
);
const PERFORMANCE_INDEXES: [(&str, &str); 7] = [
    (
        "scarlett_observability_events_by_project",
        "public.scarlett_observability_events (project_id, kind, timestamp DESC, id DESC)",
    ),
    (
        "scarlett_ai_spans_by_project",
        "public.scarlett_ai_spans (project_id, (COALESCE(\"endedAt\", \"startedAt\")) DESC)",
    ),
    (
        "scarlett_observability_events_by_org_project",
        "public.scarlett_observability_events ((COALESCE(payload->>'organizationId', 'local')), \
         project_id, kind, timestamp DESC, id DESC)",
    ),
    (
        "scarlett_ai_spans_by_org_project_trace",
        "public.scarlett_ai_spans ((COALESCE(\"organizationId\", 'local')), project_id, \"traceId\", \
         (COALESCE(\"endedAt\", \"startedAt\")) DESC, \"spanId\")",
    ),
    (
        "scarlett_span_changes_tenant_cursor_idx",
        "public.scarlett_span_changes (organization_id, project_id, xact_id, cursor_id DESC)",
    ),
    (
        "scarlett_branch_changes_tenant_cursor_idx",
        "public.scarlett_branch_changes (organization_id, project_id, xact_id, cursor_id DESC)",
    ),
    (
        "scarlett_signal_changes_tenant_cursor_idx",
        "public.scarlett_signal_changes (organization_id, project_id, xact_id, cursor_id DESC)",
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ObservabilityScope {
    organization_id: String,
    user_id: String,
    project_id: Uuid,
}

impl ObservabilityScope {
    pub(super) fn new(project: &ProjectScope, user_id: impl Into<String>) -> Self {
        Self {
            organization_id: project.org_id().to_owned(),
            user_id: user_id.into(),
            project_id: project.project_id(),
        }
    }

    pub(super) fn organization_id(&self) -> &str {
        &self.organization_id
    }

    pub(super) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(super) fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub(super) fn event_predicate(&self, prefix: &str) -> String {
        format!(
            "COALESCE({prefix}payload->>'organizationId','local')={} AND COALESCE({prefix}payload->>'userId','local')={} AND {prefix}project_id='{}'::uuid",
            sql_string(&self.organization_id),
            sql_string(&self.user_id),
            self.project_id
        )
    }

    pub(super) fn span_predicate(&self, prefix: &str) -> String {
        format!(
            "COALESCE({prefix}\"organizationId\",'local')={} AND COALESCE({prefix}\"userId\",'local')={} AND {prefix}project_id='{}'::uuid",
            sql_string(&self.organization_id),
            sql_string(&self.user_id),
            self.project_id
        )
    }

    pub(super) fn change_predicate(&self, prefix: &str) -> String {
        format!(
            "{prefix}organization_id={} AND {prefix}project_id='{}'::uuid",
            sql_string(&self.organization_id),
            self.project_id
        )
    }

    pub(super) fn span_change_join(&self, change: &str, base: &str) -> String {
        format!(
            "{change}.organization_id = COALESCE({base}\"organizationId\",'local') AND {change}.project_id = {base}.project_id"
        )
    }

    pub(super) fn event_change_join(&self, change: &str, base: &str) -> String {
        format!(
            "{change}.organization_id = COALESCE({base}.payload->>'organizationId','local') AND {change}.project_id = {base}.project_id"
        )
    }
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(super) fn resolve<'a>(
    pool: &'a sqlx::PgPool,
    request: &Request,
) -> impl Future<Output = Result<ObservabilityScope, (StatusCode, Value)>> + Send + use<'a> {
    let authorized = authorize_request(pool, request);
    async move {
        let (principal, project) = authorized.await.map_err(error_response)?;
        Ok(ObservabilityScope::new(&project, principal.user_id()))
    }
}

fn error_response(error: ApiError) -> (StatusCode, Value) {
    let status = error.status();
    match error {
        ApiError::Http(error) => {
            let mut body = json!({"error": error.detail});
            if let Some(code) = error.code {
                body["code"] = json!(code);
            }
            if let Some(meta) = error.meta {
                body["meta"] = Value::Object(meta);
            }
            (status, body)
        }
        ApiError::Validation { context, issues } => (
            status,
            json!({"error": format!("{context:?}"), "issues": issues.len()}),
        ),
    }
}

pub(crate) async fn migrate(connection: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIGRATION).execute(connection).await.map(drop)
}

const OBSERVABILITY_INDEX_LOCK: i64 = 7_214_013_112;

pub(crate) async fn performance_index_pool(
    pool: &sqlx::PgPool,
) -> Result<sqlx::PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(
                    "SELECT set_config('lock_timeout', '0', false), \
                     set_config('statement_timeout', '0', false)",
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
}

pub(crate) async fn ensure_performance_indexes(pool: sqlx::PgPool) {
    install_performance_indexes(&pool).await;
    pool.close().await;
}

async fn install_performance_indexes(pool: &sqlx::PgPool) {
    let mut connection = match pool.acquire().await {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("could not acquire a connection for observability indexes: {error}");
            return;
        }
    };
    if !claim_index_lock(&mut connection).await {
        return;
    }
    for (name, definition) in PERFORMANCE_INDEXES {
        if !table_present(&mut connection, definition).await {
            continue;
        }
        install_index(&mut connection, name, definition).await;
    }
    if let Err(error) = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(OBSERVABILITY_INDEX_LOCK)
        .execute(&mut *connection)
        .await
    {
        eprintln!("could not release observability index maintenance: {error}");
    }
}

async fn table_present(connection: &mut sqlx::PgConnection, definition: &str) -> bool {
    let Some(table) = definition.split_whitespace().next() else {
        return false;
    };
    match sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(table)
        .fetch_one(connection)
        .await
    {
        Ok(present) => present,
        Err(error) => {
            eprintln!("could not inspect observability table {table}: {error}");
            false
        }
    }
}

async fn claim_index_lock(connection: &mut sqlx::PgConnection) -> bool {
    let mut announced = false;
    loop {
        match sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(OBSERVABILITY_INDEX_LOCK)
            .fetch_one(&mut *connection)
            .await
        {
            Ok(true) => return true,
            Ok(false) => {
                if !announced {
                    eprintln!(
                        "another server is building the observability indexes; waiting for it to finish"
                    );
                    announced = true;
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            Err(error) => {
                eprintln!("could not claim observability index maintenance: {error}");
                return false;
            }
        }
    }
}

async fn install_index(connection: &mut sqlx::PgConnection, name: &str, definition: &str) {
    let valid = match index_validity(connection, name).await {
        Ok(valid) => valid,
        Err(error) => {
            eprintln!("could not inspect observability index {name}: {error}");
            return;
        }
    };
    if valid == Some(true) {
        return;
    }
    if valid == Some(false) && !drop_index_concurrently(connection, name).await {
        return;
    }
    if let Err(error) = sqlx::query(&format!(
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS {name} ON {definition}"
    ))
    .execute(&mut *connection)
    .await
    {
        eprintln!("observability index {name} was not installed: {error}");
    }
}

async fn index_validity(
    connection: &mut sqlx::PgConnection,
    name: &str,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT i.indisvalid FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indexrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relname = $1",
    )
    .bind(name)
    .fetch_optional(connection)
    .await
}

async fn drop_index_concurrently(connection: &mut sqlx::PgConnection, name: &str) -> bool {
    let exists: bool =
        match sqlx::query_scalar("SELECT to_regclass('public.' || $1::text) IS NOT NULL")
            .bind(name)
            .fetch_one(&mut *connection)
            .await
        {
            Ok(exists) => exists,
            Err(error) => {
                eprintln!("could not inspect index {name}: {error}");
                return false;
            }
        };
    if !exists {
        return true;
    }
    match sqlx::query(&format!("DROP INDEX CONCURRENTLY IF EXISTS public.{name}"))
        .execute(&mut *connection)
        .await
    {
        Ok(_) => true,
        Err(error) => {
            eprintln!("could not drop stale index {name}: {error}");
            false
        }
    }
}
