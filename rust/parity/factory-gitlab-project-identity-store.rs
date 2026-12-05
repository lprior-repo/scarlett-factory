//! PostgreSQL adapter for the installed Factory GitLab project identity reconciliation.
//!
//! `schema_ready` is a ready-schema gate, not `ensureReady`: it proves subscriptions, settings,
//! legacy binding copy are complete. Cold-profile requests defer to the original handler so its
//! ensureReady side effects remain authoritative. An empty canonical listing is readiness-checked
//! but needs no reconciliation transaction.
//!
//! Pinned behavior: storage/domains/intake/base.js `migrateSourceIds` (553–625),
//! `listBindings` (445–450), and routes.js GitLab project-list flow (217–247). The caller emits
//! the returned owned receipt as an audit event only after this transaction succeeds.

#[path = "factory-gitlab-project-identity-plan.rs"]
mod plan;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mastra_contracts::gitlab_reference::decode_source_id;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::factory_intake_bindings;

const INTEGRATION_ID: &str = "gitlab";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Receipt {
    pub(super) migrations: Vec<(String, String)>,
    pub(super) conflicts: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    UseOriginal,
    Ready(Receipt),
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
}

/// Reconcile selected and bound identities against the listed canonical GitLab source ids.
///
/// `Ready` means the ready schema was used and the transaction committed; `UseOriginal` means
/// the request belongs to Node's cold profile or its data/order cannot be reproduced safely.
pub(super) async fn reconcile(
    pool: &PgPool,
    org: &str,
    canonical_source_ids: &[&str],
) -> Result<Outcome, sqlx::Error> {
    if !factory_intake_bindings::schema_ready(pool).await? {
        return Ok(Outcome::UseOriginal);
    }
    if canonical_source_ids.is_empty() {
        return Ok(Outcome::Ready(empty_receipt()));
    }
    reconcile_ready(pool, org, canonical_source_ids).await
}

fn empty_receipt() -> Receipt {
    Receipt {
        migrations: Vec::new(),
        conflicts: Vec::new(),
    }
}

async fn reconcile_ready(
    pool: &PgPool,
    org: &str,
    canonical_source_ids: &[&str],
) -> Result<Outcome, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    let config = read_config(&mut tx, org).await?;
    let Some(config) = config else {
        tx.rollback().await?;
        return Ok(Outcome::UseOriginal);
    };
    let mut bindings = read_bindings(&mut tx, org).await?;
    if !binding_order_is_reproducible(&mut bindings) {
        tx.rollback().await?;
        return Ok(Outcome::UseOriginal);
    }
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
    if !receipt.conflicts.is_empty() {
        tx.rollback().await?;
        return Ok(Outcome::Ready(receipt));
    }
    if receipt.migrations.is_empty() {
        tx.rollback().await?;
        return Ok(Outcome::Ready(receipt));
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
    Ok(Outcome::Ready(receipt))
}

async fn read_config(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
) -> Result<Option<StoredConfig>, sqlx::Error> {
    let row = sqlx::query("SELECT config FROM intake_org_settings WHERE org_id = $1")
        .bind(org)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(Some(StoredConfig {
            value: None,
            selected_ids: Vec::new(),
        }));
    };
    let config: Value = row.try_get("config")?;
    let Some(root) = config.as_object() else {
        return Ok(None);
    };
    let integration = root.get(INTEGRATION_ID);
    if matches!(integration, Some(value) if !value.is_null() && !value.is_object()) {
        return Ok(None);
    }
    let selected_value = integration
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("sourceIds"));
    let selected = match selected_value {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(values)) => values
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .map(|items| items.into_iter().map(str::to_owned).collect()),
        Some(_) => None,
    };
    Ok(selected.map(|selected_ids| StoredConfig {
        value: Some(config),
        selected_ids,
    }))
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

fn binding_order_is_reproducible(rows: &mut [StoredBinding]) -> bool {
    if rows
        .iter()
        .any(|row| !is_lowercase_uuid(&row.factory_project_id))
    {
        return false;
    }
    rows.sort_by(|left, right| {
        left.created_at
            .timestamp_millis()
            .cmp(&right.created_at.timestamp_millis())
            .then_with(|| left.factory_project_id.cmp(&right.factory_project_id))
    });
    !rows.windows(2).any(|pair| {
        pair[0].created_at.timestamp_millis() == pair[1].created_at.timestamp_millis()
            && pair[0].factory_project_id == pair[1].factory_project_id
            && pair[0].source_id != pair[1].source_id
    })
}

fn is_lowercase_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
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
