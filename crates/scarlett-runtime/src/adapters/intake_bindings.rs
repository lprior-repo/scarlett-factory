use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, Row};

const SUBSCRIPTION_COLUMNS: [&str; 9] = [
    "id",
    "org_id",
    "integration_id",
    "source_id",
    "factory_project_id",
    "labels",
    "created_by_user_id",
    "created_at",
    "updated_at",
];

const COPY_OLDER_BINDINGS_MIGRATION: &str = "copy_intake_source_bindings_to_subscriptions";

const READINESS_SQL: &str = "\
SELECT \
  (SELECT COUNT(*) FROM information_schema.columns \
     WHERE table_schema = current_schema() \
       AND table_name = 'intake_source_subscriptions' \
       AND column_name = ANY($1::text[])) AS subscription_columns, \
  (SELECT COUNT(*) FROM information_schema.columns \
     WHERE table_schema = current_schema() AND table_name = 'intake_org_settings' \
       AND column_name IN ('id', 'org_id', 'config', 'created_at', 'updated_at')) AS config_columns, \
  (SELECT COUNT(*) FROM information_schema.columns \
     WHERE table_schema = current_schema() AND table_name = 'intake_data_migrations' \
       AND column_name IN ('name', 'completed_at')) AS migration_columns, \
  to_regclass('intake_settings') IS NOT NULL AS legacy_config, \
  to_regclass('intake_source_bindings') IS NOT NULL AS legacy_table";

const MIGRATION_MARKER_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM intake_data_migrations WHERE name = $1) AS done";

const BINDINGS_SQL: &str = "\
SELECT integration_id, source_id, factory_project_id, labels, created_at \
FROM intake_source_subscriptions \
WHERE org_id = $1 AND ($2::text IS NULL OR factory_project_id = $2)
LIMIT 2001";

#[derive(Debug, Clone, PartialEq)]
struct BindingRow {
    pub integration_id: String,
    pub source_id: String,
    pub factory_project_id: String,
    pub labels: Option<Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BindingDto<'a> {
    integration_id: &'a str,
    source_id: &'a str,
    factory_project_id: &'a str,
    labels: &'a Value,
    created_at: String,
}

#[derive(Serialize)]
struct BindingsDto<'a> {
    bindings: Vec<BindingDto<'a>>,
}

static NULL: Value = Value::Null;

pub async fn get(pool: &PgPool, org_id: &str) -> Result<Option<String>, sqlx::Error> {
    if !schema_ready(pool).await? {
        return Ok(None);
    }
    get_for_project(pool, org_id, None).await
}

pub async fn get_initialized(pool: &PgPool, org_id: &str) -> Result<Option<String>, sqlx::Error> {
    get_for_project(pool, org_id, None).await
}

pub async fn get_for_project(pool: &PgPool, org_id: &str, project: Option<&str>) -> Result<Option<String>, sqlx::Error> {
    let rows = sqlx::query(BINDINGS_SQL)
        .bind(org_id)
        .bind(project)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| -> Result<BindingRow, sqlx::Error> {
            Ok(BindingRow {
                integration_id: row.try_get("integration_id")?,
                source_id: row.try_get("source_id")?,
                factory_project_id: row.try_get("factory_project_id")?,
                labels: row.try_get::<Option<Value>, _>("labels")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    if rows.len() > 2000 {
        return Err(sqlx::Error::Protocol("intake binding limit exceeded".to_owned()));
    }
    Ok(render(rows))
}

pub async fn set_binding(
    pool: &PgPool,
    org_id: &str,
    user_id: &str,
    integration_id: &str,
    source_id: &str,
    factory_project_id: &str,
    project_scoped: bool,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id::text = $2)",
    )
    .bind(org_id)
    .bind(factory_project_id)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        tx.rollback().await?;
        return Ok(false);
    }
    if !project_scoped {
        sqlx::query(
            "DELETE FROM intake_source_subscriptions
             WHERE org_id = $1 AND integration_id = $2 AND source_id = $3
               AND factory_project_id <> $4",
        )
        .bind(org_id).bind(integration_id).bind(source_id).bind(factory_project_id)
        .execute(&mut *tx).await?;
    }
    sqlx::query(
        "INSERT INTO intake_source_subscriptions \
           (id, org_id, integration_id, source_id, factory_project_id, labels, created_by_user_id, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, NULL, $5, statement_timestamp(), statement_timestamp()) \
         ON CONFLICT (org_id, integration_id, source_id, factory_project_id) \
         DO UPDATE SET labels = NULL, updated_at = statement_timestamp()",
    )
    .bind(org_id)
    .bind(integration_id)
    .bind(source_id)
    .bind(factory_project_id)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn clear_binding(
    pool: &PgPool,
    org_id: &str,
    integration_id: &str,
    source_id: &str,
    factory_project_id: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let removed = sqlx::query(
        "DELETE FROM intake_source_subscriptions \
         WHERE org_id = $1 AND integration_id = $2 AND source_id = $3 AND factory_project_id = $4",
    )
    .bind(org_id)
    .bind(integration_id)
    .bind(source_id)
    .bind(factory_project_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(removed.rows_affected() > 0)
}

pub async fn schema_ready(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(READINESS_SQL)
        .bind(SUBSCRIPTION_COLUMNS.as_slice())
        .fetch_one(pool)
        .await?;
    if row.try_get::<i64, _>("subscription_columns")? != SUBSCRIPTION_COLUMNS.len() as i64
        || row.try_get::<i64, _>("config_columns")? != 5
        || row.try_get::<i64, _>("migration_columns")? != 2
        || row.try_get::<bool, _>("legacy_config")?
    {
        return Ok(false);
    }
    if !row.try_get::<bool, _>("legacy_table")? {
        return Ok(true);
    }
    let done: bool = sqlx::query(MIGRATION_MARKER_SQL)
        .bind(COPY_OLDER_BINDINGS_MIGRATION)
        .fetch_one(pool)
        .await?
        .try_get("done")?;
    Ok(done)
}

fn render(mut rows: Vec<BindingRow>) -> Option<String> {
    if rows.iter().any(|row| {
        !is_canonical_lowercase_uuid(&row.factory_project_id)
            || !labels_are_reproducible(row.labels.as_ref())
    }) {
        return None;
    }
    rows.sort_by(|a, b| {
        precedence_millis(a.created_at)
            .cmp(&precedence_millis(b.created_at))
            .then_with(|| a.factory_project_id.cmp(&b.factory_project_id))
    });
    if rows.windows(2).any(|pair| {
        precedence_millis(pair[0].created_at) == precedence_millis(pair[1].created_at)
            && pair[0].factory_project_id == pair[1].factory_project_id
    }) {
        return None;
    }
    let dto = BindingsDto {
        bindings: rows
            .iter()
            .map(|row| BindingDto {
                integration_id: &row.integration_id,
                source_id: &row.source_id,
                factory_project_id: &row.factory_project_id,
                labels: row.labels.as_ref().unwrap_or(&NULL),
                created_at: iso_millis(row.created_at),
            })
            .collect(),
    };
    serde_json::to_string(&dto).ok()
}

fn precedence_millis(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis()
}

fn iso_millis(at: DateTime<Utc>) -> String {
    format!(
        "{}.{:03}Z",
        at.format("%Y-%m-%dT%H:%M:%S"),
        at.timestamp_subsec_millis()
    )
}

fn labels_are_reproducible(labels: Option<&Value>) -> bool {
    match labels {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.iter().all(Value::is_string),
        Some(_) => false,
    }
}

fn is_canonical_lowercase_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
    })
}
