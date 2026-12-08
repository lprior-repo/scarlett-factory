//! Rule-evaluation commit over PostgreSQL. Port of `WorkItemsStorage.commitRuleEvaluation` in
//! `storage/domains/work-items/base.js` (split-mode cards), behind
//! [`factory_github::rules_ingest::RuleStorage`].
//!
//! One transaction: replay lookup by ingress identity, card read locked for the revision check,
//! the `cardMetadata` sync, then the ingress, evaluation and deferred-decision rows. A unique
//! violation on the ingress identity retries the whole commit once, as the JS does. The card is
//! the `factory_board_items` row (its `revision` is the revision the JS compares).
//!
//! `cardMetadata` (the JS `#syncCardIn`) is ported for a card with no work-item source: the
//! metadata merge, the pull-request reconciliation rule and the revision bump, written only when
//! the stored metadata changes, as the JS `cards.js` updater does. The JS compares the revision
//! before the sync, so the result's `revision` is the pre-sync revision. A sourced card needs the
//! source sync (`#syncWorkItemSource`, owned by the reconcile storage), so it fails closed with
//! [`RuleCommitError::UnportedSourceSync`] instead of writing a partial change.
//!
//! Scope: an `upsertLinkedWorkItem` decision needs the external source key and the work-item
//! materialization, which are not ported, so it fails closed with
//! [`RuleCommitError::UnportedUpsert`] instead of writing a partial row.
//! `approved_by` is the request's `consentedBy` for `invokeSkill` decisions; `approved_at` is the
//! commit `now` when `approved_by` is a non-empty string. Others stay NULL.

use factory_github::rules_ingest::{LinkedCard, RuleCommit, RuleStorage};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

const PULL_REQUEST_RECONCILIATION_KEY: &str = "factoryPullRequestReconciliation";

/// Failures of a rule commit.
#[derive(Debug, Error)]
pub enum RuleCommitError {
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    #[error("rule commit request field `{0}` is missing or malformed")]
    Malformed(&'static str),
    #[error("rule commit decision `upsertLinkedWorkItem` is not ported")]
    UnportedUpsert,
    #[error("rule commit cardMetadata for a sourced card needs the source sync, which is not ported")]
    UnportedSourceSync,
}

/// A rule-commit store over one pool. Implements the GitHub rule ingest's storage port.
#[derive(Clone)]
pub struct PgRuleStore {
    pool: PgPool,
}

/// A locked board row: the revision the commit compares, and the metadata the sync merges into.
struct Card {
    id: String,
    revision: i64,
    work_item_id: String,
    metadata: Option<Value>,
}

impl PgRuleStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn commit_once(&self, request: &Value) -> Result<RuleCommit, RuleCommitError> {
        let org_id = required_str(request, "orgId")?;
        let project_id = required_str(request, "factoryProjectId")?;
        let identity = required_str(
            request.get("ingress").ok_or(RuleCommitError::Malformed("ingress"))?,
            "identity",
        )?;
        let now = required_str(request, "now")?;
        let mut tx = self.pool.begin().await?;

        if let Some(prior) = find_prior_ingress(&mut tx, org_id, project_id, identity).await? {
            // Replay writes nothing for signal-only decisions. The JS re-arms only upsert
            // decisions; with those unported, fail closed rather than skip them silently.
            let decisions = prior
                .get("decisions")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            if decisions.iter().any(is_upsert) {
                return Err(RuleCommitError::UnportedUpsert);
            }
            tx.commit().await?;
            return Ok(RuleCommit::Replayed);
        }

        let card = match request.get("workItemId").and_then(Value::as_str) {
            Some(card_id) => match lock_card(&mut tx, org_id, project_id, card_id).await? {
                None => {
                    tx.commit().await?;
                    return Ok(RuleCommit::Missing);
                }
                Some(card) => {
                    let expected = request.get("expectedRevision").and_then(Value::as_i64);
                    if expected != Some(card.revision) {
                        tx.commit().await?;
                        return Ok(RuleCommit::Stale);
                    }
                    Some(card)
                }
            },
            None => None,
        };

        if let (Some(card), Some(card_metadata)) =
            (card.as_ref(), request.get("cardMetadata").filter(|value| !value.is_null()))
        {
            let card_metadata = card_metadata
                .as_object()
                .ok_or(RuleCommitError::Malformed("cardMetadata"))?;
            sync_card_metadata(&mut tx, org_id, project_id, card, card_metadata.get("metadata"), now)
                .await?;
        }

        let outcome = request
            .get("outcome")
            .ok_or(RuleCommitError::Malformed("outcome"))?;
        let outcome_status = required_str(outcome, "status")?;
        let decisions: Vec<Value> = if outcome_status == "accepted" {
            request
                .get("decisions")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, Clone::clone)
        } else {
            Vec::new()
        };
        if decisions.iter().any(is_upsert) {
            return Err(RuleCommitError::UnportedUpsert);
        }
        let consented_by = consented_by(request)?;
        let result = json!({
            "status": outcome_status,
            "itemId": card.as_ref().map(|card| card.id.clone()),
            "revision": card.as_ref().map(|card| card.revision),
            "code": outcome.get("code").cloned().unwrap_or(Value::Null),
            "reason": outcome.get("reason").cloned().unwrap_or(Value::Null),
            "decisions": decisions,
        });

        let ingress_id = insert_ingress(&mut tx, org_id, project_id, identity, &result, now).await?;
        let evaluation_id = insert_evaluation(&mut tx, &ingress_id, now).await?;
        let causal_chain = request.get("causalChain").cloned().unwrap_or_else(|| json!([]));
        let actor = request.get("actor").cloned().unwrap_or(Value::Null);
        for (ordinal, decision) in decisions.iter().enumerate() {
            let approved_by = if is_type(decision, "invokeSkill") { consented_by } else { None };
            insert_deferred_decision(
                &mut tx,
                DecisionRow {
                    org_id,
                    project_id,
                    evaluation_id: &evaluation_id,
                    work_item_id: card.as_ref().map(|card| card.id.as_str()),
                    causal_chain: &causal_chain,
                    actor: &actor,
                    decision,
                    now,
                    ordinal,
                    approved_by,
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(RuleCommit::Committed)
    }
}

impl RuleStorage for PgRuleStore {
    type Error = RuleCommitError;

    async fn commit_rule_evaluation(&self, request: Value) -> Result<RuleCommit, RuleCommitError> {
        match self.commit_once(&request).await {
            // The JS retries the whole commit once on a unique violation (a concurrent ingress
            // with the same identity); the retry replays the winner's row.
            Err(RuleCommitError::Database(error)) if is_unique_violation(&error) => {
                self.commit_once(&request).await
            }
            result => result,
        }
    }

    async fn get(&self, org_id: &str, id: &str) -> Result<Option<LinkedCard>, RuleCommitError> {
        let row = sqlx::query(
            "SELECT b.id::text AS id, b.revision::bigint AS revision \
             FROM factory_board_items b \
             WHERE b.org_id = $1 AND b.id::text = $2",
        )
        .bind(org_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(linked_from_row)
            .transpose()
            .map_err(RuleCommitError::Database)
    }
}

fn linked_from_row(row: sqlx::postgres::PgRow) -> Result<LinkedCard, sqlx::Error> {
    Ok(LinkedCard {
        id: row.try_get("id")?,
        revision: row.try_get("revision")?,
    })
}

struct DecisionRow<'a> {
    org_id: &'a str,
    project_id: &'a str,
    evaluation_id: &'a str,
    work_item_id: Option<&'a str>,
    causal_chain: &'a Value,
    actor: &'a Value,
    decision: &'a Value,
    now: &'a str,
    ordinal: usize,
    approved_by: Option<&'a str>,
}

fn required_str<'a>(value: &'a Value, key: &'static str) -> Result<&'a str, RuleCommitError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or(RuleCommitError::Malformed(key))
}

/// The request's `consentedBy`: absent or null is no approver; anything but a string is malformed.
fn consented_by(request: &Value) -> Result<Option<&str>, RuleCommitError> {
    match request.get("consentedBy") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(by)) => Ok(Some(by.as_str())),
        Some(_) => Err(RuleCommitError::Malformed("consentedBy")),
    }
}

fn is_type(decision: &Value, kind: &str) -> bool {
    decision.get("type").and_then(Value::as_str) == Some(kind)
}

fn is_upsert(decision: &Value) -> bool {
    is_type(decision, "upsertLinkedWorkItem")
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

async fn find_prior_ingress(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: &str,
    identity: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT result FROM factory_rule_ingress \
         WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(identity)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| row.try_get("result")).transpose()
}

/// Reads the board row and locks it, so a concurrent revision bump waits for this commit.
/// `None` when the card is gone.
async fn lock_card(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: &str,
    card_id: &str,
) -> Result<Option<Card>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT b.id::text AS id, b.revision::bigint AS revision, b.work_item_id, b.metadata \
         FROM factory_board_items b \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = $3 \
         FOR UPDATE",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(card_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|row| {
        Ok(Card {
            id: row.try_get("id")?,
            revision: row.try_get("revision")?,
            work_item_id: row.try_get("work_item_id")?,
            metadata: row.try_get("metadata")?,
        })
    })
    .transpose()
}

/// The JS `#syncCardIn` for a card with no work-item source. `patch` is `cardMetadata.metadata`:
/// absent leaves the metadata alone, null clears it, an object merges over the stored metadata.
/// The board row is written (metadata, revision + 1) only when the stored metadata changes.
async fn sync_card_metadata(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: &str,
    card: &Card,
    patch: Option<&Value>,
    now: &str,
) -> Result<(), RuleCommitError> {
    if has_source(tx, org_id, project_id, &card.work_item_id).await? {
        return Err(RuleCommitError::UnportedSourceSync);
    }
    let next = match patch {
        None => return Ok(()),
        Some(Value::Null) => Value::Null,
        Some(Value::Object(patch)) => merge_metadata(card.metadata.as_ref(), patch)?,
        Some(_) => return Err(RuleCommitError::Malformed("cardMetadata.metadata")),
    };
    let stored = card.metadata.clone().unwrap_or(Value::Null);
    if next == stored {
        return Ok(());
    }
    sqlx::query(
        "UPDATE factory_board_items \
         SET metadata = $4, revision = revision + 1, updated_at = $5::timestamptz, \
             changed_at = GREATEST($5::timestamptz, COALESCE(changed_at, '-infinity'::timestamptz) \
                          + interval '1 millisecond') \
         WHERE org_id = $1 AND factory_project_id = $2 AND id::text = $3",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(&card.id)
    .bind(if next.is_null() { None } else { Some(&next) })
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The JS `applyUpdate` metadata merge: the patch over the stored metadata. A null
/// pull-request reconciliation in the patch is dropped unless the stored value is `merged`,
/// `closed` or null.
fn merge_metadata(
    stored: Option<&Value>,
    patch: &Map<String, Value>,
) -> Result<Value, RuleCommitError> {
    let mut merged = match stored {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(object)) => object.clone(),
        Some(_) => return Err(RuleCommitError::Malformed("factory_board_items.metadata")),
    };
    let reconciliation = stored.and_then(|stored| stored.get(PULL_REQUEST_RECONCILIATION_KEY));
    let keep_null = matches!(
        reconciliation,
        Some(Value::String(state)) if state == "merged" || state == "closed"
    ) || reconciliation == Some(&Value::Null);
    for (key, value) in patch {
        if key == PULL_REQUEST_RECONCILIATION_KEY && value.is_null() && !keep_null {
            continue;
        }
        merged.insert(key.clone(), value.clone());
    }
    Ok(Value::Object(merged))
}

async fn has_source(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: &str,
    work_item_id: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        "SELECT EXISTS (SELECT 1 FROM factory_work_item_sources \
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3) AS sourced",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(work_item_id)
    .fetch_one(&mut **tx)
    .await?;
    row.try_get("sourced")
}

async fn insert_ingress(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: &str,
    identity: &str,
    result: &Value,
    now: &str,
) -> Result<String, sqlx::Error> {
    let row = sqlx::query(
        "INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5::timestamptz) RETURNING id::text AS id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(identity)
    .bind(result)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;
    row.try_get("id")
}

async fn insert_evaluation(
    tx: &mut Transaction<'_, Postgres>,
    ingress_id: &str,
    now: &str,
) -> Result<String, sqlx::Error> {
    let row = sqlx::query(
        "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at) \
         VALUES (gen_random_uuid(), $1, $2::timestamptz) RETURNING id::text AS id",
    )
    .bind(ingress_id)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;
    row.try_get("id")
}

/// One pending deferred decision. Ordinal `n` is stamped `created_at = now + n ms`, as the JS
/// does, so the decisions of one evaluation keep their order.
async fn insert_deferred_decision(
    tx: &mut Transaction<'_, Postgres>,
    row: DecisionRow<'_>,
) -> Result<(), RuleCommitError> {
    let idempotency_key = row
        .decision
        .get("idempotencyKey")
        .and_then(Value::as_str)
        .ok_or(RuleCommitError::Malformed("idempotencyKey"))?;
    let ordinal = i64::try_from(row.ordinal).map_err(|_| RuleCommitError::Malformed("ordinal"))?;
    let approved_at = row.approved_by.filter(|by| !by.is_empty()).map(|_| row.now);
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (\
            id, org_id, factory_project_id, evaluation_id, work_item_id, source_key, \
            idempotency_key, causal_chain, actor, decision, status, attempts, delivery_generation, \
            available_at, lease_owner, lease_expires_at, last_error, completed_at, \
            approved_at, approved_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, NULL, $5, $6, $7, $8, 'pending', 0, 0, \
            $9::timestamptz, NULL, NULL, NULL, NULL, $11::timestamptz, $12::text, \
            $9::timestamptz + ($10::bigint * interval '1 millisecond'), $9::timestamptz)",
    )
    .bind(row.org_id)
    .bind(row.project_id)
    .bind(row.evaluation_id)
    .bind(row.work_item_id)
    .bind(idempotency_key)
    .bind(row.causal_chain)
    .bind(row.actor)
    .bind(row.decision)
    .bind(row.now)
    .bind(ordinal)
    .bind(approved_at)
    .bind(row.approved_by)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
