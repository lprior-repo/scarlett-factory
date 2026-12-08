//! Rule-evaluation commit over PostgreSQL. Port of `WorkItemsStorage.commitRuleEvaluation` in
//! `storage/domains/work-items/base.js` (split-mode cards), behind
//! [`factory_github::rules_ingest::RuleStorage`].
//!
//! One transaction: replay lookup by ingress identity, card read locked for the revision check,
//! then the ingress, evaluation and deferred-decision rows. A unique violation on the ingress
//! identity retries the whole commit once, as the JS does. The card is the `factory_board_items`
//! row (its `revision` is the revision the JS compares).
//!
//! Scope: the GitHub request builder emits only `signalActivity` decisions, whose `source_key` is
//! NULL (`decisionSourceKey` returns null for non-upsert decisions). An `upsertLinkedWorkItem`
//! decision needs the external source key and the work-item materialization, which are not ported,
//! so it fails closed with [`RuleCommitError::UnportedUpsert`] instead of writing a partial row.
//! The JS `cardMetadata` sync (`#syncCardIn`) is not in the GitHub request and is not ported.
//! `approved_at`/`approved_by` stay NULL: they are set only for `invokeSkill` decisions.

use factory_github::rules_ingest::{LinkedCard, RuleCommit, RuleStorage};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

/// Failures of a rule commit.
#[derive(Debug, Error)]
pub enum RuleCommitError {
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    #[error("rule commit request field `{0}` is missing or malformed")]
    Malformed(&'static str),
    #[error("rule commit decision `upsertLinkedWorkItem` is not ported")]
    UnportedUpsert,
}

/// A rule-commit store over one pool. Implements the GitHub rule ingest's storage port.
#[derive(Clone)]
pub struct PgRuleStore {
    pool: PgPool,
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

        let linked = match request.get("workItemId").and_then(Value::as_str) {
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
        let result = json!({
            "status": outcome_status,
            "itemId": linked.as_ref().map(|card| card.id.clone()),
            "revision": linked.as_ref().map(|card| card.revision),
            "code": outcome.get("code").cloned().unwrap_or(Value::Null),
            "reason": outcome.get("reason").cloned().unwrap_or(Value::Null),
            "decisions": decisions,
        });

        let ingress_id = insert_ingress(&mut tx, org_id, project_id, identity, &result, now).await?;
        let evaluation_id = insert_evaluation(&mut tx, &ingress_id, now).await?;
        let causal_chain = request.get("causalChain").cloned().unwrap_or_else(|| json!([]));
        let actor = request.get("actor").cloned().unwrap_or(Value::Null);
        for (ordinal, decision) in decisions.iter().enumerate() {
            insert_deferred_decision(
                &mut tx,
                DecisionRow {
                    org_id,
                    project_id,
                    evaluation_id: &evaluation_id,
                    work_item_id: linked.as_ref().map(|card| card.id.as_str()),
                    causal_chain: &causal_chain,
                    actor: &actor,
                    decision,
                    now,
                    ordinal,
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
        row.map(card_from_row)
            .transpose()
            .map_err(RuleCommitError::Database)
    }
}

fn card_from_row(row: sqlx::postgres::PgRow) -> Result<LinkedCard, sqlx::Error> {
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
}

fn required_str<'a>(value: &'a Value, key: &'static str) -> Result<&'a str, RuleCommitError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or(RuleCommitError::Malformed(key))
}

fn is_upsert(decision: &Value) -> bool {
    decision.get("type").and_then(Value::as_str) == Some("upsertLinkedWorkItem")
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
) -> Result<Option<LinkedCard>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT b.id::text AS id, b.revision::bigint AS revision \
         FROM factory_board_items b \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = $3 \
         FOR UPDATE",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(card_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(card_from_row).transpose()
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
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (\
            id, org_id, factory_project_id, evaluation_id, work_item_id, source_key, \
            idempotency_key, causal_chain, actor, decision, status, attempts, delivery_generation, \
            available_at, lease_owner, lease_expires_at, last_error, completed_at, \
            approved_at, approved_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, NULL, $5, $6, $7, $8, 'pending', 0, 0, \
            $9::timestamptz, NULL, NULL, NULL, NULL, NULL, NULL, \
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
    .execute(&mut **tx)
    .await?;
    Ok(())
}
