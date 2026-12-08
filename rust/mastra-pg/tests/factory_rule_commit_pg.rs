//! Proves `PgRuleStore::commit_rule_evaluation` against a disposable PostgreSQL cluster built from
//! the shipped fresh-create DDL (`parity/whole-schema-*.sql` via `factory-fresh-schema/sources.rs`).
//!
//! Runs only when `SCARLETT_PG_RULE_COMMIT_DISPOSABLE=yes` and
//! `SCARLETT_PG_RULE_COMMIT_TEST_URL` names a Unix-socket URL (`?host=<dir>`). The lab script
//! (`scripts/factory-rule-commit-pg.sh`) starts that cluster under `bwrap --unshare-net`, so TCP
//! is unreachable and the live service is never touched.

#[allow(dead_code)]
#[path = "../../parity/factory-fresh-schema/sources.rs"]
mod sources;

use std::error::Error;

use factory_github::rules_ingest::{RuleCommit, RuleStorage};
use mastra_pg::factory_rule_commit::{PgRuleStore, RuleCommitError};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, postgres::PgPoolOptions};

type TestResult = Result<(), Box<dyn Error>>;

const ORG: &str = "org-1";
const PROJECT: &str = "proj-1";
const CARD: &str = "00000000-0000-4000-8000-000000000001";
const MISSING_CARD: &str = "00000000-0000-4000-8000-0000000000ff";
const EXPECTED_STATEMENTS: usize = 271;

fn gated_url() -> Result<String, Box<dyn Error>> {
    if std::env::var("SCARLETT_PG_RULE_COMMIT_DISPOSABLE").as_deref() != Ok("yes") {
        return Err("set SCARLETT_PG_RULE_COMMIT_DISPOSABLE=yes for the disposable cluster".into());
    }
    let url = std::env::var("SCARLETT_PG_RULE_COMMIT_TEST_URL")?;
    if !url.contains("?host=/") || url.contains(":54339") {
        return Err("refusing a non-socket or live-lab PostgreSQL URL".into());
    }
    Ok(url)
}

/// Applies the shipped fresh-create DDL in one transaction, as `ensure_public_schema` does for an
/// empty cluster.
async fn create_shipped_schema(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    let statements = sources::statements();
    if statements.len() != EXPECTED_STATEMENTS {
        return Err(format!("schema has {} statements", statements.len()).into());
    }
    let mut tx = pool.begin().await?;
    for statement in statements {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn seed_card(pool: &PgPool, revision: i32) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, \
         stages, stage_history, sessions, revision, created_by, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, 'wi-9', 'intake', '[]', '[]', '[]', $4, 'test', now(), now())",
    )
    .bind(CARD)
    .bind(ORG)
    .bind(PROJECT)
    .bind(revision)
    .execute(pool)
    .await?;
    Ok(())
}

fn request(identity: &str, work_item: Option<&str>, expected: i64, decisions: Value) -> Value {
    json!({
        "orgId": ORG,
        "factoryProjectId": PROJECT,
        "workItemId": work_item,
        "ingress": { "identity": identity },
        "expectedRevision": expected,
        "actor": { "type": "github", "login": "alice", "trusted": false,
                   "factoryAuthored": false, "human": true },
        "outcome": { "status": "accepted" },
        "decisions": decisions,
        "causalChain": [],
        "now": "2026-01-02T03:04:05.000Z",
    })
}

fn signal(key: &str) -> Value {
    json!({
        "type": "signalActivity", "idempotencyKey": key, "event": "work_item.edited",
        "reference": "acme/widgets#9", "url": "https://github.com/acme/widgets/issues/9",
        "author": "alice", "authorTrusted": false,
    })
}

async fn count(pool: &PgPool, sql: &str, identity: &str) -> Result<i64, Box<dyn Error>> {
    let n: i64 = sqlx::query(sql)
        .bind(identity)
        .fetch_one(pool)
        .await?
        .try_get(0)?;
    Ok(n)
}

async fn ingress_rows(pool: &PgPool, identity: &str) -> Result<i64, Box<dyn Error>> {
    count(pool, "SELECT count(*) FROM factory_rule_ingress WHERE identity = $1", identity).await
}

async fn decision_rows(pool: &PgPool, identity: &str) -> Result<i64, Box<dyn Error>> {
    count(
        pool,
        "SELECT count(*) FROM factory_deferred_decisions d \
         JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id \
         JOIN factory_rule_ingress i ON i.id::text = e.ingress_id \
         WHERE i.identity = $1 AND d.status = 'pending'",
        identity,
    )
    .await
}

async fn card_revision(pool: &PgPool) -> Result<i32, Box<dyn Error>> {
    Ok(sqlx::query("SELECT revision FROM factory_board_items WHERE id::text = $1")
        .bind(CARD)
        .fetch_one(pool)
        .await?
        .try_get("revision")?)
}

async fn card_state(pool: &PgPool) -> Result<(i32, Option<Value>), Box<dyn Error>> {
    let row = sqlx::query("SELECT revision, metadata FROM factory_board_items WHERE id::text = $1")
        .bind(CARD)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("revision")?, row.try_get("metadata")?))
}

async fn approval(pool: &PgPool, identity: &str) -> Result<(Option<String>, bool), Box<dyn Error>> {
    let row = sqlx::query(
        "SELECT d.approved_by, d.approved_at IS NOT NULL AS approved FROM factory_deferred_decisions d \
         JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id \
         JOIN factory_rule_ingress i ON i.id::text = e.ingress_id WHERE i.identity = $1",
    )
    .bind(identity)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get("approved_by")?, row.try_get("approved")?))
}

fn with_metadata(mut request: Value, metadata: Value) -> Value {
    request["cardMetadata"] = json!({ "userId": "user-1", "metadata": metadata });
    request
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rule_commit_matches_js_against_shipped_schema() -> TestResult {
    let url = gated_url()?;
    let pool = PgPoolOptions::new().max_connections(12).connect(&url).await?;
    create_shipped_schema(&pool).await?;
    seed_card(&pool, 7).await?;
    let store = PgRuleStore::new(pool.clone());

    // 1. Commit: ingress, evaluation and one pending decision land; card revision is untouched.
    let first = request("id-commit", Some(CARD), 7, json!([signal("k-commit")]));
    assert_eq!(store.commit_rule_evaluation(first.clone()).await?, RuleCommit::Committed);
    assert_eq!(ingress_rows(&pool, "id-commit").await?, 1);
    assert_eq!(decision_rows(&pool, "id-commit").await?, 1);
    assert_eq!(card_revision(&pool).await?, 7, "the JS does not bump the card revision");
    let stored: Value = sqlx::query(
        "SELECT result FROM factory_rule_ingress WHERE identity = 'id-commit'",
    )
    .fetch_one(&pool)
    .await?
    .try_get("result")?;
    assert_eq!(stored["itemId"], json!(CARD));
    assert_eq!(stored["revision"], json!(7));
    assert_eq!(stored["status"], json!("accepted"));

    // 2. Same identity again: Replayed, nothing new written.
    assert_eq!(store.commit_rule_evaluation(first.clone()).await?, RuleCommit::Replayed);
    assert_eq!(ingress_rows(&pool, "id-commit").await?, 1);
    assert_eq!(decision_rows(&pool, "id-commit").await?, 1);

    // 3. Concurrent writers with one receipt, all linked to the same card: exactly one commits
    //    and the rest return Replayed, with no error and no duplicate rows.
    let racer = request("id-race", Some(CARD), 7, json!([signal("k-race")]));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        let racer = racer.clone();
        tasks.push(tokio::spawn(async move { store.commit_rule_evaluation(racer).await }));
    }
    let mut outcomes = Vec::new();
    for task in tasks {
        outcomes.push(task.await??);
    }
    let committed = outcomes.iter().filter(|o| **o == RuleCommit::Committed).count();
    let replayed = outcomes.iter().filter(|o| **o == RuleCommit::Replayed).count();
    assert_eq!((committed, replayed), (1, 7), "outcomes: {outcomes:?}");
    assert_eq!(ingress_rows(&pool, "id-race").await?, 1);
    assert_eq!(decision_rows(&pool, "id-race").await?, 1);

    // 4. Stale revision: no rows for this identity, card unchanged.
    let stale = request("id-stale", Some(CARD), 6, json!([signal("k-stale")]));
    assert_eq!(store.commit_rule_evaluation(stale).await?, RuleCommit::Stale);
    assert_eq!(ingress_rows(&pool, "id-stale").await?, 0);
    assert_eq!(decision_rows(&pool, "id-stale").await?, 0);

    // 5. Missing card: no rows for this identity.
    let missing = request("id-missing", Some(MISSING_CARD), 7, json!([signal("k-missing")]));
    assert_eq!(store.commit_rule_evaluation(missing).await?, RuleCommit::Missing);
    assert_eq!(ingress_rows(&pool, "id-missing").await?, 0);

    // 6. Failure after the ingress insert (decision without idempotencyKey): the transaction rolls
    //    back, so no ingress or evaluation row survives.
    let broken = request(
        "id-fail",
        None,
        0,
        json!([{ "type": "signalActivity", "event": "work_item.edited" }]),
    );
    match store.commit_rule_evaluation(broken).await {
        Err(RuleCommitError::Malformed("idempotencyKey")) => {}
        other => return Err(format!("expected Malformed idempotencyKey, got {other:?}").into()),
    }
    assert_eq!(ingress_rows(&pool, "id-fail").await?, 0, "failed commit left an ingress row");
    let orphan_evals: i64 = sqlx::query(
        "SELECT count(*) FROM factory_rule_evaluations e WHERE NOT EXISTS \
         (SELECT 1 FROM factory_rule_ingress i WHERE i.id::text = e.ingress_id)",
    )
    .fetch_one(&pool)
    .await?
    .try_get(0)?;
    assert_eq!(orphan_evals, 0, "failed commit left an evaluation row");

    // 7. Later healthy retry with the same identity commits.
    let healthy = request("id-fail", None, 0, json!([signal("k-fail")]));
    assert_eq!(store.commit_rule_evaluation(healthy).await?, RuleCommit::Committed);
    assert_eq!(ingress_rows(&pool, "id-fail").await?, 1);
    assert_eq!(decision_rows(&pool, "id-fail").await?, 1);

    // 8. upsertLinkedWorkItem is not ported: fail closed, no partial rows.
    let upsert = request(
        "id-upsert",
        None,
        0,
        json!([{ "type": "upsertLinkedWorkItem", "idempotencyKey": "k-up",
                 "source": "github", "sourceKey": "acme/widgets#10" }]),
    );
    assert!(matches!(
        store.commit_rule_evaluation(upsert).await,
        Err(RuleCommitError::UnportedUpsert)
    ));
    assert_eq!(ingress_rows(&pool, "id-upsert").await?, 0);

    // 9. cardMetadata merges into the card and bumps its revision. The result keeps the
    //    pre-sync revision, as the JS compares before the sync.
    let merged = with_metadata(request("id-meta-1", Some(CARD), 7, json!([])), json!({ "owner": "alice" }));
    assert_eq!(store.commit_rule_evaluation(merged).await?, RuleCommit::Committed);
    assert_eq!(card_state(&pool).await?, (8, Some(json!({ "owner": "alice" }))));
    let result: Value = sqlx::query("SELECT result FROM factory_rule_ingress WHERE identity = 'id-meta-1'")
        .fetch_one(&pool)
        .await?
        .try_get("result")?;
    assert_eq!(result["revision"], json!(7));

    // 10. A patch merges over the stored metadata; an unchanged result writes nothing.
    let widen = with_metadata(request("id-meta-2", Some(CARD), 8, json!([])), json!({ "team": "core" }));
    assert_eq!(store.commit_rule_evaluation(widen).await?, RuleCommit::Committed);
    assert_eq!(card_state(&pool).await?, (9, Some(json!({ "owner": "alice", "team": "core" }))));
    let same = with_metadata(request("id-meta-3", Some(CARD), 9, json!([])), json!({ "team": "core" }));
    assert_eq!(store.commit_rule_evaluation(same).await?, RuleCommit::Committed);
    assert_eq!(
        card_state(&pool).await?,
        (9, Some(json!({ "owner": "alice", "team": "core" }))),
        "unchanged metadata must not bump the revision"
    );

    // 11. A null pull-request reconciliation is dropped while the stored state is open, and kept
    //     once the stored state is merged.
    let open = with_metadata(
        request("id-meta-4", Some(CARD), 9, json!([])),
        json!({ "factoryPullRequestReconciliation": "pending" }),
    );
    assert_eq!(store.commit_rule_evaluation(open).await?, RuleCommit::Committed);
    let clear = with_metadata(
        request("id-meta-5", Some(CARD), 10, json!([])),
        json!({ "factoryPullRequestReconciliation": null }),
    );
    assert_eq!(store.commit_rule_evaluation(clear).await?, RuleCommit::Committed);
    assert_eq!(
        card_state(&pool).await?,
        (10, Some(json!({ "owner": "alice", "team": "core", "factoryPullRequestReconciliation": "pending" }))),
        "a dropped null reconciliation must leave the card unchanged"
    );
    let merged_pr = with_metadata(
        request("id-meta-6", Some(CARD), 10, json!([])),
        json!({ "factoryPullRequestReconciliation": "merged" }),
    );
    assert_eq!(store.commit_rule_evaluation(merged_pr).await?, RuleCommit::Committed);
    let null_when_merged = with_metadata(
        request("id-meta-7", Some(CARD), 11, json!([])),
        json!({ "factoryPullRequestReconciliation": null }),
    );
    assert_eq!(store.commit_rule_evaluation(null_when_merged).await?, RuleCommit::Committed);
    assert_eq!(
        card_state(&pool).await?,
        (
            12,
            Some(json!({ "owner": "alice", "team": "core", "factoryPullRequestReconciliation": null })),
        ),
    );

    // 12. A null cardMetadata.metadata clears the stored metadata and bumps the revision.
    let cleared = with_metadata(request("id-meta-8", Some(CARD), 12, json!([])), Value::Null);
    assert_eq!(store.commit_rule_evaluation(cleared).await?, RuleCommit::Committed);
    assert_eq!(card_state(&pool).await?, (13, None));

    // 13. A card with a work-item source needs the source sync, which is not ported: fail closed,
    //     with no card write and no ingress row.
    sqlx::query(
        "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, provider, \
         integration_id, source_type, external_id, labels, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, 'wi-9', 'github', 'int-1', 'issue', 'ext-1', '[]', now(), now())",
    )
    .bind(ORG)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let sourced = with_metadata(request("id-src", Some(CARD), 13, json!([])), json!({ "owner": "bob" }));
    assert!(matches!(
        store.commit_rule_evaluation(sourced).await,
        Err(RuleCommitError::UnportedSourceSync)
    ));
    assert_eq!(card_state(&pool).await?, (13, None));
    assert_eq!(ingress_rows(&pool, "id-src").await?, 0);
    sqlx::query("DELETE FROM factory_work_item_sources WHERE work_item_id = 'wi-9'")
        .execute(&pool)
        .await?;

    // 14. A metadata change followed by a malformed decision rolls back: no card write, no ingress.
    let rollback = with_metadata(
        request(
            "id-rollback",
            Some(CARD),
            13,
            json!([{ "type": "signalActivity", "event": "work_item.edited" }]),
        ),
        json!({ "owner": "carol" }),
    );
    assert!(matches!(
        store.commit_rule_evaluation(rollback).await,
        Err(RuleCommitError::Malformed("idempotencyKey"))
    ));
    assert_eq!(card_state(&pool).await?, (13, None), "failed commit left a card write");
    assert_eq!(ingress_rows(&pool, "id-rollback").await?, 0);

    // 15. invokeSkill takes the consenting actor and a commit-time approval; a signal decision
    //     keeps approved_by and approved_at NULL even when consentedBy is present.
    let mut approve = request(
        "id-approve",
        None,
        0,
        json!([{ "type": "invokeSkill", "idempotencyKey": "k-skill" }]),
    );
    approve["consentedBy"] = json!("bob");
    assert_eq!(store.commit_rule_evaluation(approve).await?, RuleCommit::Committed);
    assert_eq!(approval(&pool, "id-approve").await?, (Some("bob".to_string()), true));
    let mut unapproved = request("id-signal-consent", None, 0, json!([signal("k-sig")]));
    unapproved["consentedBy"] = json!("bob");
    assert_eq!(store.commit_rule_evaluation(unapproved).await?, RuleCommit::Committed);
    assert_eq!(approval(&pool, "id-signal-consent").await?, (None, false));

    Ok(())
}
