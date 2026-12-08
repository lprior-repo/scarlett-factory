//! PostgreSQL adapter for the installed Factory GitLab project identity reconciliation.
//!
//! Every request runs the native `ensureReady` port first (`factory_intake_init`), so the cold
//! schema and legacy rows are initialized as the original's `intake.ensureReady()` does before the
//! read (routes.js `reconcileGitLabSourceIdentity`, 217–247). Reconciliation then always runs, so
//! malformed stored selections throw at the same access sites as the original.
//!
//! Pinned behavior: storage/domains/intake/base.js `migrateSourceIds` (553–625),
//! `inPrecedenceOrder` (171) behind `listBindings` (445–450), and routes.js GitLab project-list
//! flow (217–247). The caller emits the returned owned receipt as an audit event only after this
//! transaction succeeds.

#[path = "factory-gitlab-project-identity-plan.rs"]
mod plan;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mastra_contracts::gitlab_reference::decode_source_id;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::factory_intake_init;

const INTEGRATION_ID: &str = "gitlab";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Receipt {
    pub(super) migrations: Vec<(String, String)>,
    pub(super) conflicts: Vec<(String, String)>,
}

/// Why reconciliation failed: a database error, or a JavaScript TypeError message the original
/// throws from the same access site with the same text.
#[derive(Debug)]
pub(super) enum Failure {
    Database(sqlx::Error),
    Js(&'static str),
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Clone, Debug)]
struct StoredBinding {
    source_id: String,
    factory_project_id: String,
    labels: Option<Value>,
    created_at: DateTime<Utc>,
}

struct StoredConfig {
    value: Option<Value>,
    selected_ids: Vec<String>,
    /// Error `migrateSourceIds` throws when a migration must rewrite this stored config.
    rewrite_error: Option<&'static str>,
}

/// Reconcile selected and bound identities against the listed canonical GitLab source ids.
pub(super) async fn reconcile(
    pool: &PgPool,
    org: &str,
    canonical_source_ids: &[&str],
) -> Result<Receipt, Failure> {
    factory_intake_init::ensure_intake_ready(pool).await?;
    reconcile_ready(pool, org, canonical_source_ids).await
}

async fn reconcile_ready(
    pool: &PgPool,
    org: &str,
    canonical_source_ids: &[&str],
) -> Result<Receipt, Failure> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let config = read_config(&mut tx, org).await?;
    let mut bindings = read_bindings(&mut tx, org).await?;
    sort_in_precedence_order(&mut bindings);
    let subscriptions = bindings
        .iter()
        .map(|row| plan::Subscription {
            source_id: row.source_id.as_str(),
            factory_project_id: row.factory_project_id.as_str(),
            labels: row.labels.as_ref(),
        })
        .collect::<Vec<_>>();
    let selected = config
        .selected_ids
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let decoded = decoded_sources(canonical_source_ids, &selected, &subscriptions);
    let plan = plan::plan_gitlab_identity_reconciliation(
        canonical_source_ids,
        &selected,
        &subscriptions,
        config.value.as_ref(),
        INTEGRATION_ID,
        &decoded,
    );
    let receipt = owned_receipt(&plan.receipt);
    if !receipt.conflicts.is_empty() || receipt.migrations.is_empty() {
        tx.rollback().await?;
        return Ok(receipt);
    }
    if let Some(message) = config.rewrite_error {
        tx.rollback().await?;
        return Err(Failure::Js(message));
    }
    apply_subscription_writes(&mut tx, org, &plan.subscription_writes).await?;
    if let Some(next_config) = plan.config_rewrite {
        sqlx::query("UPDATE intake_org_settings SET config = $2, updated_at = date_trunc('milliseconds', transaction_timestamp()) WHERE org_id = $1")
            .bind(org)
            .bind(next_config)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(receipt)
}

/// `reconcileGitLabSourceIdentity` reads `config.gitlab?.sourceIds ?? []`, then decodes each
/// selected id (`[...selected]`), which throws for the first non-string array element, for any
/// non-iterable value, and for a null root when a migration writes the config.
async fn read_config(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
) -> Result<StoredConfig, Failure> {
    let row = sqlx::query("SELECT config FROM intake_org_settings WHERE org_id = $1")
        .bind(org)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(StoredConfig {
            value: None,
            selected_ids: Vec::new(),
            rewrite_error: None,
        });
    };
    let config: Value = row.try_get("config")?;
    let source_ids = config
        .get(INTEGRATION_ID)
        .and_then(|entry| entry.get("sourceIds"));
    let (selected_ids, rewrite_error) = match source_ids {
        None | Some(Value::Null) => (
            Vec::new(),
            config
                .is_null()
                .then_some("Cannot read properties of null (reading 'gitlab')"),
        ),
        Some(Value::Array(values)) => (selected_array(values)?, None),
        // Spreading a string yields its code points; the rewrite then calls `.map` on the string.
        Some(Value::String(text)) => (
            text.chars().map(String::from).collect(),
            Some("selected.map is not a function"),
        ),
        Some(_) => return Err(Failure::Js("selected is not iterable")),
    };
    Ok(StoredConfig {
        value: Some(config),
        selected_ids,
        rewrite_error,
    })
}

fn selected_array(values: &[Value]) -> Result<Vec<String>, Failure> {
    values
        .iter()
        .map(|value| match value {
            Value::String(text) => Ok(text.clone()),
            Value::Null => Err(Failure::Js(
                "Cannot read properties of null (reading 'startsWith')",
            )),
            _ => Err(Failure::Js("value.startsWith is not a function")),
        })
        .collect()
}

async fn read_bindings(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
) -> Result<Vec<StoredBinding>, sqlx::Error> {
    sqlx::query("SELECT source_id, factory_project_id::text AS factory_project_id, labels, created_at FROM intake_source_subscriptions WHERE org_id = $1 AND integration_id = $2")
        .bind(org)
        .bind(INTEGRATION_ID)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredBinding {
                source_id: row.try_get("source_id")?,
                factory_project_id: row.try_get("factory_project_id")?,
                labels: row.try_get("labels")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect()
}

/// Node's `inPrecedenceOrder`: millisecond creation time, then `factoryProjectId` with
/// `localeCompare`. Canonical lowercase UUIDs order identically under bytes, so a byte compare
/// matches. The sort is stable, so exact ties keep the physical order of the unordered query,
/// which the original's `findMany` also returns.
fn sort_in_precedence_order(rows: &mut [StoredBinding]) {
    rows.sort_by(|left, right| {
        left.created_at
            .timestamp_millis()
            .cmp(&right.created_at.timestamp_millis())
            .then_with(|| left.factory_project_id.cmp(&right.factory_project_id))
    });
}

fn decoded_sources<'a>(
    canonical: &[&'a str],
    selected: &[&'a str],
    subscriptions: &[plan::Subscription<'a>],
) -> HashMap<&'a str, plan::DecodedSourceReference> {
    canonical
        .iter()
        .copied()
        .chain(selected.iter().copied())
        .chain(subscriptions.iter().map(|binding| binding.source_id))
        .fold(HashSet::new(), |mut seen, id| {
            seen.insert(id);
            seen
        })
        .into_iter()
        .filter_map(|id| {
            decode_source_id(id).map(|reference| {
                (
                    id,
                    plan::DecodedSourceReference {
                        has_host: reference.has_host(),
                        project_id: reference.project_id,
                    },
                )
            })
        })
        .collect()
}

fn owned_receipt(receipt: &plan::MigrationReceipt<'_>) -> Receipt {
    Receipt {
        migrations: receipt
            .migrations
            .iter()
            .map(|migration| (migration.from.to_owned(), migration.to.to_owned()))
            .collect(),
        conflicts: receipt
            .conflicts
            .iter()
            .map(|migration| (migration.from.to_owned(), migration.to.to_owned()))
            .collect(),
    }
}

async fn apply_subscription_writes(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    writes: &[plan::SubscriptionWrite<'_>],
) -> Result<(), sqlx::Error> {
    for write in writes {
        match write.action {
            plan::SubscriptionAction::RenameTo(destination) => {
                sqlx::query("UPDATE intake_source_subscriptions SET source_id = $3, updated_at = date_trunc('milliseconds', transaction_timestamp()) WHERE org_id = $1 AND integration_id = $2 AND source_id = $4")
                    .bind(org)
                    .bind(INTEGRATION_ID)
                    .bind(destination)
                    .bind(write.source_id)
                    .execute(&mut **tx)
                    .await?;
            }
            plan::SubscriptionAction::Delete => {
                sqlx::query("DELETE FROM intake_source_subscriptions WHERE org_id = $1 AND integration_id = $2 AND source_id = $3")
                    .bind(org)
                    .bind(INTEGRATION_ID)
                    .bind(write.source_id)
                    .execute(&mut **tx)
                    .await?;
            }
        }
    }
    Ok(())
}
