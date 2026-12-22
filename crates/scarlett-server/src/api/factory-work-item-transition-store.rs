use chrono::{DateTime, SecondsFormat, Utc};
use scarlett_runtime::pg::factory_dispatch_leases::begin_claim_transaction;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};

use super::factory_feed_events::bump_board_version;

const INGRESS_CONSTRAINT: &str = "factory_rule_ingress_tenant_identity_unique";
const RECEIPT: &str = "SELECT result FROM factory_rule_ingress
    WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3";
const REQUEST_FINGERPRINT: &str = "_requestFingerprint";
const MISSING_ITEM: &str = "_missingItem";
const CANONICAL_PHASE_REASON: &str =
    "The work item does not have one canonical phase on the requested board.";

macro_rules! card_query {
    ($columns:literal $(, $lock:literal)?) => {
        concat!("SELECT ", $columns, "
         FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id
              AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid AND b.board = $4
           AND NOT EXISTS (SELECT 1 FROM factory_work_item_sources s WHERE s.org_id = b.org_id
               AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id
               HAVING count(*) > 1 OR count(*) <> count(*) FILTER (WHERE
                   s.provider = 'beads' AND s.integration_id = 'beads' AND s.source_type = 'issue'
                   AND s.role = 'origin' AND s.external_id LIKE 'issue:beads:%'
                   AND s.workspace_id IS NULL AND s.url IS NULL))
           AND NOT EXISTS (SELECT 1 FROM factory_run_bindings rb WHERE rb.org_id = b.org_id
               AND rb.factory_project_id = b.factory_project_id AND rb.work_item_id = b.id::text
               AND rb.status = 'active' AND rb.id::text <> $5::text)
           AND NOT EXISTS (SELECT 1 FROM factory_work_item_subscriptions s WHERE s.org_id = b.org_id
               AND s.work_item_id = b.id::text)
           AND NOT coalesce(b.metadata ? 'phaseGoal', false)", $($lock)?)
    };
}

pub(super) struct Move<'a> {
    pub(super) org: &'a str,
    pub(super) project: &'a str,
    pub(super) actor: &'a str,
    pub(super) card: &'a str,
    pub(super) board: &'a str,
    pub(super) board_id: &'a str,
    pub(super) board_revision: i32,
    pub(super) stage: &'a str,
    pub(super) expected: i64,
    pub(super) ingress: &'a str,
    pub(super) cause: &'a str,
    pub(super) reenter: bool,
    pub(super) runner: Option<&'a Value>,
}

#[derive(FromRow)]
struct Card {
    id: String,
    stages: Value,
    #[sqlx(json)]
    stage_history: Vec<Value>,
    revision: i32,
    armed: bool,
}

pub(super) enum Outcome {
    OutsideContract,
    Missing,
    Replay(Value),
    Evaluated {
        result: Value,
        from: Option<String>,
        title: Option<String>,
        changed: bool,
        queued: bool,
        retired_bindings: Vec<RetiredBinding>,
    },
    ConflictingReplay,
}

pub(super) enum Allowance {
    Allowed,
    Refused(String),
    Outside,
}

pub(super) async fn replay(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    ingress: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar::<_, Value>(RECEIPT)
        .bind(org)
        .bind(project)
        .bind(ingress)
        .fetch_optional(connection)
        .await
        .map(|stored| stored.map(public_receipt))
}

pub(super) async fn replay_request(
    connection: &mut PgConnection,
    request: &Move<'_>,
) -> Result<Option<Outcome>, sqlx::Error> {
    replay_fingerprint(
        connection,
        request.org,
        request.project,
        request.ingress,
        &move_fingerprint(request),
    )
    .await
}

pub(super) async fn replay_fingerprint(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    ingress: &str,
    fingerprint: &Value,
) -> Result<Option<Outcome>, sqlx::Error> {
    let stored: Option<Value> = sqlx::query_scalar(RECEIPT)
        .bind(org)
        .bind(project)
        .bind(ingress)
        .fetch_optional(connection)
        .await?;
    Ok(stored.map(|receipt| {
        if receipt.get(REQUEST_FINGERPRINT) != Some(fingerprint) {
            return Outcome::ConflictingReplay;
        }
        if receipt.get(MISSING_ITEM) == Some(&Value::Bool(true)) {
            return Outcome::Missing;
        }
        Outcome::Replay(public_receipt(receipt))
    }))
}

fn public_receipt(mut receipt: Value) -> Value {
    if let Some(object) = receipt.as_object_mut() {
        object.remove(REQUEST_FINGERPRINT);
        object.remove(MISSING_ITEM);
    }
    receipt
}

pub(super) fn request_fingerprint(
    actor: &str,
    card: &str,
    board: &str,
    stage: &str,
    expected: i64,
    cause: &str,
    reenter: bool,
) -> Value {
    json!({
        "actor": actor,
        "card": card,
        "board": board,
        "stage": stage,
        "expectedRevision": expected,
        "cause": cause,
        "reenter": reenter,
    })
}

fn move_fingerprint(request: &Move<'_>) -> Value {
    request_fingerprint(
        request.actor,
        request.card,
        request.board,
        request.stage,
        request.expected,
        request.cause,
        request.reenter,
    )
}

pub(super) async fn commit_with_binding(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    commit_move(pool, request, binding_id, None, allows).await
}

#[derive(Clone, Copy)]
pub(super) enum ManualMove {
    Resting,
    Working,
    Terminal,
}

#[derive(FromRow)]
pub(super) struct RetiredBinding {
    pub(super) session_id: String,
    pub(super) thread_id: String,
    pub(super) has_open_run: bool,
}

pub(super) async fn commit_manual(
    pool: &PgPool,
    request: &Move<'_>,
    mode: ManualMove,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    commit_move(pool, request, None, Some(mode), allows).await
}

async fn commit_move(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    manual: Option<ManualMove>,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    match commit_once(pool, request, binding_id, manual, &allows).await {
        Err(failure @ sqlx::Error::Database(_))
            if failure
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::constraint)
                == Some(INGRESS_CONSTRAINT) =>
        {
            replay_request(&mut *pool.acquire().await?, request)
                .await?
                .ok_or(failure)
        }
        result => result,
    }
}

async fn commit_once(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    manual: Option<ManualMove>,
    allows: &impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    let phase_outcome = request.cause == "phase_outcome";
    let mut tx = if phase_outcome {
        begin_claim_transaction(pool).await?
    } else {
        pool.begin().await?
    };
    let Move {
        org,
        project,
        ..
    } = *request;
    if let Some(outcome) = replay_request(&mut tx, request).await? {
        return Ok(outcome);
    }
    if !lock_active_binding(&mut tx, request, binding_id).await? {
        return Ok(Outcome::OutsideContract);
    }
    let snapshot: Option<(String, Value, i32)> =
        sqlx::query_as(card_query!("w.title, b.stages, b.revision"))
            .bind(org)
            .bind(project)
            .bind(request.card)
            .bind(request.board)
            .bind(binding_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((title, stages, snapshot_revision)) = snapshot else {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM factory_board_items WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid)",
        )
        .bind(org)
        .bind(project)
        .bind(request.card)
        .fetch_one(&mut *tx)
        .await?;
        if exists {
            return Ok(Outcome::OutsideContract);
        }
        return refuse_absent(tx, request).await;
    };
    let Some(from) = stage(&stages) else {
        return refuse(tx, request, title, None, CANONICAL_PHASE_REASON).await;
    };
    if binding_id.is_none() && i64::from(snapshot_revision) != request.expected {
        return replay_or_stale(tx, request, title, from, snapshot_revision).await;
    }
    match verdict(from, allows) {
        Ok(()) => {}
        Err(None) => return Ok(Outcome::OutsideContract),
        Err(Some(reason)) => return refuse(tx, request, title, Some(from), &reason).await,
    }
    if !lock_board(&mut tx, request).await? {
        return Ok(Outcome::OutsideContract);
    }
    let card = sqlx::query_as::<_, Card>(card_query!(
        "b.id::text AS id, b.stages, b.stage_history, b.revision,
             b.autonomy_armed_at IS NOT NULL AS armed",
        " FOR UPDATE OF b, w"
    ))
    .bind(org)
    .bind(project)
    .bind(request.card)
    .bind(request.board)
    .bind(binding_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(Card {
        id,
        stages,
        mut stage_history,
        revision,
        armed,
    }) = card
    else {
        return refuse_absent(tx, request).await;
    };
    let Some(current) = stage(&stages) else {
        return Ok(Outcome::OutsideContract);
    };
    if i64::from(revision) != request.expected {
        return replay_or_stale(tx, request, title, current, revision).await;
    }
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    if current != from {
        return Ok(Outcome::OutsideContract);
    }

    let moved = from != request.stage;
    let Some(next_revision) = revision.checked_add(i32::from(moved)) else {
        return Ok(Outcome::OutsideContract);
    };
    let entering = moved || request.reenter;
    if matches!(manual, Some(ManualMove::Working))
        && entering
        && has_busy_binding(&mut tx, request).await?
    {
        return refuse_with_code(
            tx,
            request,
            title,
            Some(from),
            "card_busy",
            "Another run can't start while this card is busy.",
        ).await;
    }
    let changed = moved || armed;
    if moved {
        move_history(&mut stage_history, from, request, now);
    }
    if changed {
        sqlx::query(
            "UPDATE factory_board_items SET autonomy_armed_at = NULL,
                 stages = CASE WHEN $2 THEN $3 ELSE stages END,
                 stage_history = CASE WHEN $2 THEN $4 ELSE stage_history END,
                 revision = $5, updated_at = CASE WHEN $2 THEN $6 ELSE updated_at END,
                 changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()),
                                       date_trunc('milliseconds', changed_at) + interval '1 millisecond')
             WHERE id = $1::uuid",
        )
        .bind(&id)
        .bind(moved)
        .bind(json!([request.stage]))
        .bind(sqlx::types::Json(stage_history))
        .bind(next_revision)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    let result = accepted(&transition, &id, next_revision, from, request, &title);
    if !request.revoke_binding(&mut tx, binding_id).await? {
        return Ok(Outcome::OutsideContract);
    }
    let retired_bindings = if matches!(manual, Some(ManualMove::Terminal)) && entering {
        close_manual_bindings(&mut tx, request, now).await?
    } else {
        Vec::new()
    };
    settle(tx, request, from, title, result, now, changed, retired_bindings).await
}

async fn has_busy_binding(
    tx: &mut Transaction<'_, Postgres>,
    request: &Move<'_>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_run_bindings b
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.work_item_id = $3
           AND b.status = 'active'
           AND (EXISTS (SELECT 1 FROM factory_open_runs r
                        WHERE r.binding_id = b.id::text AND r.ended_at IS NULL AND r.closed_at IS NULL)
                OR EXISTS (SELECT 1 FROM factory_pending_starts p
                           WHERE p.binding_id = b.id::text AND p.status IN ('pending', 'retry', 'leased'))))",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_one(&mut **tx)
    .await
}

async fn close_manual_bindings(
    tx: &mut Transaction<'_, Postgres>,
    request: &Move<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<RetiredBinding>, sqlx::Error> {
    sqlx::query_as(
        "WITH revoked AS (
             UPDATE factory_run_bindings b SET status = 'revoked', revoked_at = $4
             WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.work_item_id = $3 AND b.status = 'active'
             RETURNING b.id::text AS id, b.session_id, b.thread_id
         ), retired AS (
             UPDATE factory_pending_starts p SET status = 'failed', updated_at = $4,
                 lease_owner = NULL, lease_expires_at = NULL,
                 failure_code = 'binding_unavailable', last_error = 'Binding revoked by terminal card move'
             FROM revoked b WHERE p.binding_id = b.id AND p.org_id = $1
               AND p.factory_project_id = $2 AND p.status IN ('pending', 'retry')
         )
         SELECT b.session_id, b.thread_id, EXISTS (SELECT 1 FROM factory_open_runs r
             WHERE r.binding_id = b.id AND r.ended_at IS NULL AND r.closed_at IS NULL) AS has_open_run
         FROM revoked b",
    )
    .bind(request.org).bind(request.project).bind(request.card).bind(now)
    .fetch_all(&mut **tx).await
}

impl Move<'_> {
    async fn revoke_binding(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Option<&str>,
    ) -> sqlx::Result<bool> {
        revoke_binding(tx, self.org, self.project, self.card, id).await
    }
}

pub(super) async fn revoke_binding(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    card: &str,
    binding_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    if let Some(binding_id) = binding_id {
        let updated = sqlx::query(
            "UPDATE factory_run_bindings SET status = 'revoked', revoked_at = date_trunc('milliseconds', clock_timestamp()) \
             WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3 \
               AND work_item_id = $4 AND status = 'active'",
        )
        .bind(binding_id)
        .bind(org)
        .bind(project)
        .bind(card)
        .execute(&mut **tx)
        .await?;
        return Ok(updated.rows_affected() == 1);
    }
    Ok(true)
}

async fn lock_active_binding(
    tx: &mut Transaction<'_, Postgres>,
    request: &Move<'_>,
    binding_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let Some(binding_id) = binding_id else {
        return Ok(true);
    };
    let active: Option<String> = sqlx::query_scalar(
        "SELECT id::text FROM factory_run_bindings WHERE id::text = $1 \
         AND org_id = $2 AND factory_project_id = $3 AND work_item_id = $4 \
         AND status = 'active' FOR UPDATE",
    )
    .bind(binding_id)
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(active.is_some())
}

fn verdict(from: &str, allows: &impl Fn(&str) -> Option<Allowance>) -> Result<(), Option<String>> {
    match allows(from) {
        Some(Allowance::Allowed) => Ok(()),
        Some(Allowance::Outside) => Err(None),
        Some(Allowance::Refused(reason)) => Err(Some(reason)),
        None => Err(Some(CANONICAL_PHASE_REASON.to_owned())),
    }
}

async fn lock_board(
    connection: &mut PgConnection,
    request: &Move<'_>,
) -> Result<bool, sqlx::Error> {
    let locked: Option<bool> = sqlx::query_scalar(
        "SELECT true FROM factory_boards WHERE id = $1::uuid AND org_id = $2
         AND factory_project_id = $3 AND board_key = $4 AND revision = $5 FOR SHARE",
    )
    .bind(request.board_id)
    .bind(request.org)
    .bind(request.project)
    .bind(request.board)
    .bind(request.board_revision)
    .fetch_optional(connection)
    .await?;
    Ok(locked.is_some())
}

pub(super) fn supported_runner(runner: &Value) -> bool {
    matches!(runner["context"].as_str(), Some("work" | "review"))
        && runner["skill"]
            .as_str()
            .is_some_and(|skill| !skill.trim().is_empty())
}

pub(super) fn phase_decisions(
    runner: &Value,
    stage: &str,
    from: &str,
    ingress: &str,
    item: scarlett_runtime::agents::phase_runner::WorkItemFacts,
) -> Value {
    use scarlett_runtime::agents::phase_runner::{
        Board, BoardPhase, EntryRule, PhaseRunner, phase_run_decision,
    };
    let phase = BoardPhase {
        kind: "working".into(),
        runner: PhaseRunner {
            context: runner["context"].as_str().unwrap_or_default().into(),
            skill: runner["skill"].as_str().map(str::to_owned),
            instructions: runner["instructions"].as_str().map(str::to_owned),
            goal: runner.get("goal").cloned(),
        },
    };
    let board = Board {
        phases: [(stage.to_owned(), phase)].into(),
    };
    let rule = EntryRule {
        from_stage: from.into(),
        ingress_id: ingress.into(),
        item,
    };
    json!(phase_run_decision(&board, stage, &rule, Default::default()).as_slice())
}

fn accepted(
    transition: &str,
    card: &str,
    revision: i32,
    from: &str,
    request: &Move<'_>,
    title: &str,
) -> Value {
    let human = request.ingress.starts_with("human:");
    let message = format!(
        "This work was moved from the {from} stage to the {} stage.",
        request.stage
    );
    let decisions = if let Some(runner) = request.runner {
        let mut decisions = phase_decisions(
            runner,
            request.stage,
            from,
            request.ingress,
            scarlett_runtime::agents::phase_runner::WorkItemFacts {
                title: title.into(),
                url: None,
                source: "local".into(),
                metadata: None,
            },
        );
        if human && request.cause != "run_start" && decisions.get(0).is_some() {
            decisions[0]["precedingMessage"] = json!(message);
        }
        decisions
    } else if human && from != request.stage && request.cause != "run_start" {
        json!([{"type":"sendMessage", "idempotencyKey":format!("factory-stage:{transition}"),
            "message":message,
            "priority":"urgent", "idleBehavior":"wake"}])
    } else {
        json!([])
    };
    json!({"status":"accepted", "transitionId":transition, "itemId":card,
        "revision":revision, "stage":request.stage, "decisions":decisions})
}

fn stale(transition: &str, card: &str, revision: i32, current: &str) -> Value {
    json!({"status":"rejected", "transitionId":transition, "itemId":card,
        "code":"stale", "reason":format!("The card changed (now revision {revision}, in {current}). Retry with expectedRevision {revision} if the move still applies.")})
}

async fn settle(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    from: &str,
    title: String,
    result: Value,
    now: DateTime<Utc>,
    changed: bool,
    retired_bindings: Vec<RetiredBinding>,
) -> Result<Outcome, sqlx::Error> {
    let queued = result["decisions"].get(0).is_some();
    let evaluation = record_evaluation(&mut tx, request, &result, now).await?;
    if queued {
        let decision = &result["decisions"][0];
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                 work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                 delivery_generation, failure_occurrence, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, '[]'::jsonb, $6, 'pending', 0, 0, 0, $7, $7, $7)",
        )
        .bind(request.org)
        .bind(request.project)
        .bind(evaluation)
        .bind(result["itemId"].as_str())
        .bind(decision["idempotencyKey"].as_str())
        .bind(decision)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    if changed {
        bump_board_version(&mut *tx, request.org, request.project).await?;
    }
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
        from: Some(from.to_owned()),
        title: Some(title),
        changed,
        queued,
        retired_bindings,
    })
}

async fn replay_or_stale(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    title: String,
    from: &str,
    revision: i32,
) -> Result<Outcome, sqlx::Error> {
    if let Some(outcome) = replay_request(&mut tx, request).await? {
        return Ok(outcome);
    }
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let result = stale(&transition, request.card, revision, from);
    record_receipt(&mut tx, request, &result, now, false).await?;
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
        from: Some(from.to_owned()),
        title: Some(title),
        changed: false,
        queued: false,
        retired_bindings: Vec::new(),
    })
}

async fn refuse(
    tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    title: String,
    from: Option<&str>,
    reason: &str,
) -> Result<Outcome, sqlx::Error> {
    refuse_with_code(tx, request, title, from, "invalid_transition", reason).await
}

async fn refuse_with_code(
    tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    title: String,
    from: Option<&str>,
    code: &str,
    reason: &str,
) -> Result<Outcome, sqlx::Error> {
    let result = record_refusal(tx, request, code, reason).await?;
    Ok(Outcome::Evaluated {
        result,
        from: from.map(str::to_owned),
        title: Some(title),
        changed: false,
        queued: false,
        retired_bindings: Vec::new(),
    })
}

async fn refuse_absent(
    tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
) -> Result<Outcome, sqlx::Error> {
    record_missing_card(tx, request).await?;
    Ok(Outcome::Missing)
}

fn rejected(transition: &str, card: &str, code: &str, reason: &str) -> Value {
    json!({"status":"rejected", "transitionId":transition, "itemId":card,
        "code":code, "reason":reason})
}

async fn record_missing_card(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
) -> Result<Value, sqlx::Error> {
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let result = rejected(&transition, request.card, "invalid_transition", "Work item not found.");
    record_receipt(&mut tx, request, &result, now, true).await?;
    tx.commit().await?;
    Ok(result)
}

async fn record_refusal(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    code: &str,
    reason: &str,
) -> Result<Value, sqlx::Error> {
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let result = rejected(&transition, request.card, code, reason);
    record_evaluation(&mut tx, request, &result, now).await?;
    tx.commit().await?;
    Ok(result)
}

async fn record_receipt(
    connection: &mut PgConnection,
    request: &Move<'_>,
    result: &Value,
    now: DateTime<Utc>,
    missing_item: bool,
) -> Result<String, sqlx::Error> {
    let mut stored_result = result.clone();
    if let Some(object) = stored_result.as_object_mut() {
        object.insert(REQUEST_FINGERPRINT.to_owned(), move_fingerprint(request));
        if missing_item {
            object.insert(MISSING_ITEM.to_owned(), Value::Bool(true));
        }
    }
    sqlx::query_scalar(
        "INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) RETURNING id::text",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.ingress)
    .bind(stored_result)
    .bind(now)
    .fetch_one(connection)
    .await
}

async fn record_evaluation(
    connection: &mut PgConnection,
    request: &Move<'_>,
    result: &Value,
    now: DateTime<Utc>,
) -> Result<String, sqlx::Error> {
    let ingress = record_receipt(connection, request, result, now, false).await?;
    sqlx::query_scalar(
        "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
         VALUES (gen_random_uuid(), $1, $2) RETURNING id::text",
    )
    .bind(ingress)
    .bind(now)
    .fetch_one(connection)
    .await
}

pub(super) fn stage(stages: &Value) -> Option<&str> {
    let [only] = stages.as_array()?.as_slice() else {
        return None;
    };
    only.as_str()
}

fn move_history(entries: &mut Vec<Value>, from: &str, request: &Move<'_>, now: DateTime<Utc>) {
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let _ = super::factory_work_item_card_update::exit_stage(
        entries,
        |entry| {
            entry["stage"].as_str() == Some(from)
                && entry
                    .as_object()
                    .is_some_and(|fields| !fields.contains_key("exitedAt"))
        },
        request.actor,
        &timestamp,
    );
    entries.push(super::factory_work_item_card_update::stage_entry(
        request.stage,
        request.actor,
        &timestamp,
    ));
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::fresh_schema::tests::Lab;

    const PROJECT: &str = "fixture-project";
    const BOARD: &str = "72000000-0000-4000-8000-000000000001";
    const WORK: &str = "72000000-0000-4000-8000-000000000002";
    const CARD: &str = "72000000-0000-4000-8000-000000000003";
    const BINDING: &str = "72000000-0000-4000-8000-000000000004";

    async fn seed(
        pool: &PgPool,
        stages: &str,
        metadata: Option<&str>,
        card_revision: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position,
                 revision, created_by, created_at, updated_by, updated_at)
             VALUES ($1::uuid, 'local', $2, 'triage-lab', 'Triage Lab', 0, 1, 'local', now(), 'local', now())",
        )
        .bind(BOARD)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
             VALUES ($1::uuid, 'local', $2, 'Fixture', 3, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z')",
        )
        .bind(WORK)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                 stage_history, sessions, metadata, revision, autonomy_armed_at, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'local', $2, $3, 'triage-lab', $4::jsonb, '[]'::jsonb, '{}'::jsonb,
                 $5::jsonb, $6, NULL, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z')",
        )
        .bind(CARD)
        .bind(PROJECT)
        .bind(WORK)
        .bind(stages)
        .bind(metadata)
        .bind(card_revision)
        .execute(pool)
        .await?;
        Ok(())
    }

    fn request(ingress: &str, board_revision: i32, expected: i64) -> Move<'_> {
        Move {
            org: "local",
            project: PROJECT,
            actor: "local",
            card: CARD,
            board: "triage-lab",
            board_id: BOARD,
            board_revision,
            stage: "held",
            expected,
            ingress,
            cause: "move",
            reenter: false,
            runner: None,
        }
    }

    async fn assert_outside(
        lab: Lab,
        request: &Move<'_>,
        allows: impl Fn(&str) -> Option<Allowance>,
    ) -> Result<(), Box<dyn Error>> {
        let outcome = commit_manual(&lab.pool, request, ManualMove::Resting, allows).await?;
        assert!(matches!(outcome, Outcome::OutsideContract));
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress WHERE identity = $1")
                .bind(request.ingress)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(receipts, 0);
        lab.finish().await
    }

    async fn bind_run(pool: &PgPool, closed: bool, start: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'local', $2, $3, 'work', 'thread', $2, 'thread', 'branch', 'active', now())",
        )
        .bind(BINDING)
        .bind(PROJECT)
        .bind(CARD)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id,
                 factory_project_id, work_item_id, session_id, thread_id, branch, closed_at, created_at)
             VALUES ('kickoff', $1, 'work', 'local', 'local', $2, $3, 'thread', 'thread', 'branch',
                 CASE WHEN $4 THEN 1::bigint END, now())",
        )
        .bind(BINDING)
        .bind(PROJECT)
        .bind(CARD)
        .bind(closed)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'kickoff', 'start', $3, 1, now(), now(), now())",
        )
        .bind(PROJECT)
        .bind(BINDING)
        .bind(start)
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn resting_move_leaves_an_open_run_bound() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_open_run").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, false, "sent").await?;
        assert!(matches!(
            commit_manual(&lab.pool, &request("open-run", 1, 3), ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { changed: true, retired_bindings, .. } if retired_bindings.is_empty()
        ));
        let state: (Value, String, Option<i64>) = sqlx::query_as(
            "SELECT b.stages, r.status, o.closed_at FROM factory_board_items b
             JOIN factory_run_bindings r ON r.work_item_id = b.id::text
             JOIN factory_open_runs o ON o.binding_id = r.id::text WHERE b.id = $1::uuid",
        ).bind(CARD).fetch_one(&lab.pool).await?;
        assert_eq!(state, (json!(["held"]), "active".into(), None));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn queued_starts_block_working_moves_but_are_retired_by_terminal_moves() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_queued_start").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, true, "pending").await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id,
                 kickoff_key, message, status, attempts, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'retry', 'start', 'retry', 1, now(), now(), now())",
        ).bind(PROJECT).bind(BINDING).execute(&lab.pool).await?;
        assert!(matches!(
            commit_manual(&lab.pool, &request("queued-working", 1, 3), ManualMove::Working, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { result, changed: false, .. } if result["code"] == "card_busy"
        ));
        let terminal = Move { stage: "done", ..request("queued-terminal", 1, 3) };
        assert!(matches!(
            commit_manual(&lab.pool, &terminal, ManualMove::Terminal, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { result, changed: true, retired_bindings, .. }
                if result["stage"] == "done" && retired_bindings.len() == 1 && !retired_bindings[0].has_open_run
        ));
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT kickoff_key, status FROM factory_pending_starts WHERE binding_id = $1 ORDER BY kickoff_key",
        ).bind(BINDING).fetch_all(&lab.pool).await?;
        assert_eq!(rows, vec![("kickoff".into(), "failed".into()), ("retry".into(), "failed".into())]);
        use scarlett_runtime::pg::factory_dispatch_leases::{LeaseClaim, claim_pending_starts};
        let now_ms = Utc::now().timestamp_millis() + 1_000;
        assert!(claim_pending_starts(&lab.pool, LeaseClaim {
            owner_id: "test-worker", now_ms, lease_expires_at_ms: now_ms + 60_000, limit: 2,
        }).await?.is_empty());
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn card_with_a_finished_run_moves_by_hand_and_keeps_its_binding()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_finished_run").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, true, "sent").await?;
        assert!(matches!(
            commit_manual(&lab.pool, &request("finished-run", 1, 3), ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { result, changed: true, .. } if result["status"] == "accepted"
        ));
        let (stages, binding): (Value, String) = sqlx::query_as(
            "SELECT b.stages, r.status FROM factory_board_items b
             JOIN factory_run_bindings r ON r.work_item_id = b.id::text WHERE b.id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(stages, json!(["held"]));
        assert_eq!(binding, "active");
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn finished_run_does_not_block_queueing_a_working_move()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_bound_runner").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, true, "sent").await?;
        let runner = json!({"skill": "factory-plan", "context": "work"});
        let request = Move {
            runner: Some(&runner),
            ..request("bound-runner", 1, 3)
        };
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Working, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { result, changed: true, queued: true, .. } if result["status"] == "accepted"
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn agent_move_is_still_refused_while_another_seat_is_bound() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_other_seat").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, true, "sent").await?;
        let reporting: String = sqlx::query_scalar(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'review', 'other', $1, 'other', 'branch',
                 'active', now()) RETURNING id::text",
        )
        .bind(PROJECT)
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        let request = Move {
            cause: "phase_outcome",
            ..request("other-seat", 1, 3)
        };
        assert!(matches!(
            commit_with_binding(&lab.pool, &request, Some(&reporting), |_| Some(Allowance::Allowed)).await?,
            Outcome::OutsideContract
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn card_with_a_phase_goal_is_outside_the_local_card_subset() -> Result<(), Box<dyn Error>>
    {
        let Some(lab) = Lab::open("transition_phase_goal").await? else {
            return Ok(());
        };
        seed(
            &lab.pool,
            r#"["queued"]"#,
            Some(r#"{"phaseGoal":{"text":"ship"}}"#),
            3,
        )
        .await?;
        let ingress = "barrier-phase-goal";
        assert_outside(lab, &request(ingress, 1, 3), |_| Some(Allowance::Allowed)).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn card_in_several_stages_is_rejected_without_mutation() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_multi_stage").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued","held"]"#, None, 3).await?;
        let history = json!([
            {"stage":"queued","enteredAt":"2026-01-02T00:00:00.000Z","by":"fixture"},
            {"stage":"held","enteredAt":"2026-01-02T00:00:01.000Z","by":"fixture"}
        ]);
        sqlx::query("UPDATE factory_board_items SET stage_history = $2 WHERE id = $1::uuid")
            .bind(CARD)
            .bind(sqlx::types::Json(&history))
            .execute(&lab.pool)
            .await?;
        let ingress = "barrier-multi-stage";
        let before: (Value, Value, i32) = sqlx::query_as(
            "SELECT stages, stage_history, revision FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        let request = request(ingress, 1, 3);
        let outcome = commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?;
        let result = match outcome {
            Outcome::Evaluated {
                result,
                from: None,
                changed: false,
                queued: false,
                ..
            } => result,
            _ => return Err("expected a recorded canonical-phase rejection".into()),
        };
        assert_eq!(result["status"], "rejected");
        assert_eq!(result["code"], "invalid_transition");
        assert_eq!(result["itemId"], CARD);
        assert_eq!(result["reason"], CANONICAL_PHASE_REASON);
        let after: (Value, Value, i32) = sqlx::query_as(
            "SELECT stages, stage_history, revision FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(after, before);
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress WHERE identity = $1")
                .bind(ingress)
                .fetch_one(&lab.pool)
                .await?;
        let evaluations: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_rule_evaluations e JOIN factory_rule_ingress i ON i.id::text = e.ingress_id WHERE i.identity = $1",
        )
        .bind(ingress)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(receipts, 1);
        assert_eq!(evaluations, 1);
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Replay(replayed) if replayed == result
        ));
        let conflicting = Move { stage: "done", ..request };
        assert!(matches!(
            commit_manual(&lab.pool, &conflicting, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::ConflictingReplay
        ));
        assert_eq!(
            replay(&mut *lab.pool.acquire().await?, "local", PROJECT, ingress).await?,
            Some(result)
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn absent_card_has_typed_replay_without_public_marker() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_absent_card").await? else {
            return Ok(());
        };
        let request = request("barrier-absent-card", 1, 3);
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Missing
        ));
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Missing
        ));
        let stored: Value = sqlx::query_scalar(
            "SELECT result FROM factory_rule_ingress WHERE org_id = 'local'
             AND factory_project_id = $1 AND identity = $2",
        )
        .bind(PROJECT)
        .bind(request.ingress)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(stored[MISSING_ITEM], true);
        assert!(matches!(
            replay_fingerprint(
                &mut *lab.pool.acquire().await?,
                "local",
                PROJECT,
                request.ingress,
                &move_fingerprint(&request),
            )
            .await?,
            Some(Outcome::Missing)
        ));
        assert!(matches!(
            replay_fingerprint(
                &mut *lab.pool.acquire().await?,
                "local",
                PROJECT,
                request.ingress,
                &request_fingerprint("local", CARD, "triage-lab", "done", 3, "move", false),
            )
            .await?,
            Some(Outcome::ConflictingReplay)
        ));
        let conflicting = Move { stage: "done", ..request };
        assert!(matches!(
            commit_manual(&lab.pool, &conflicting, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::ConflictingReplay
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn bound_agent_move_outside_allowance_does_not_record_receipt()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_outside_allowance").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, false, "sent").await?;
        let request = Move { cause: "phase_outcome", ..request("outside-agent-allowance", 1, 3) };
        assert!(matches!(
            commit_with_binding(&lab.pool, &request, Some(BINDING), |_| Some(Allowance::Outside)).await?,
            Outcome::OutsideContract
        ));
        assert!(replay(&mut *lab.pool.acquire().await?, "local", PROJECT, request.ingress).await?.is_none());
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn stale_board_revision_under_the_lock_is_outside_the_contract()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_board_revision").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        let ingress = "barrier-board-revision";
        assert_outside(lab, &request(ingress, 2, 3), |_| Some(Allowance::Allowed)).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn move_past_the_maximum_revision_is_outside_the_contract() -> Result<(), Box<dyn Error>>
    {
        let Some(lab) = Lab::open("transition_revision_overflow").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, i32::MAX).await?;
        let ingress = "barrier-revision-overflow";
        assert_outside(lab, &request(ingress, 1, i64::from(i32::MAX)), |_| {
            Some(Allowance::Allowed)
        })
        .await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn board_version_failure_rolls_back_move_and_receipt_for_retry()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_board_version_retry").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        let before: (Value, Value, i32, DateTime<Utc>, DateTime<Utc>, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT stages, stage_history, revision, updated_at, changed_at, autonomy_armed_at
             FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        let initial_versions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_board_versions WHERE org_id = 'local'
             AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_one(&lab.pool)
        .await?;
        let initial_version: Option<String> = sqlx::query_scalar(
            "SELECT version FROM factory_board_versions WHERE org_id = 'local'
             AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_optional(&lab.pool)
        .await?;
        sqlx::raw_sql(
            "CREATE FUNCTION public.reject_transition_board_version() RETURNS trigger
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'reject transition board version'; END $$;
             CREATE TRIGGER reject_transition_board_version
             BEFORE INSERT OR UPDATE ON public.factory_board_versions
             FOR EACH ROW EXECUTE FUNCTION public.reject_transition_board_version();",
        )
        .execute(&lab.pool)
        .await?;
        let ingress = "transition-board-version-retry";
        let request = request(ingress, 1, 3);
        assert!(commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed))
            .await
            .is_err());
        let after: (Value, Value, i32, DateTime<Utc>, DateTime<Utc>, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT stages, stage_history, revision, updated_at, changed_at, autonomy_armed_at
             FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(after, before);
        let receipts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_rule_ingress WHERE org_id = 'local'
             AND factory_project_id = $1 AND identity = $2",
        )
        .bind(PROJECT)
        .bind(ingress)
        .fetch_one(&lab.pool)
        .await?;
        let versions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_board_versions WHERE org_id = 'local'
             AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(receipts, 0);
        assert_eq!(versions, initial_versions);
        let version: Option<String> = sqlx::query_scalar(
            "SELECT version FROM factory_board_versions WHERE org_id = 'local'
             AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_optional(&lab.pool)
        .await?;
        assert_eq!(version.as_deref(), initial_version.as_deref());
        sqlx::raw_sql(
            "DROP TRIGGER reject_transition_board_version ON public.factory_board_versions;
             DROP FUNCTION public.reject_transition_board_version();",
        )
        .execute(&lab.pool)
        .await?;
        let outcome = commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?;
        let result = match outcome {
            Outcome::Evaluated {
                result,
                changed: true,
                ..
            } => result,
            _ => return Err("retry did not complete the transition".into()),
        };
        assert_eq!(result["status"], "accepted");
        let (stages, _, revision): (Value, Value, i32) = sqlx::query_as(
            "SELECT stages, stage_history, revision FROM factory_board_items WHERE id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(stages, json!(["held"]));
        assert_eq!(revision, 4);
        let receipts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_rule_ingress WHERE org_id = 'local'
             AND factory_project_id = $1 AND identity = $2",
        )
        .bind(PROJECT)
        .bind(ingress)
        .fetch_one(&lab.pool)
        .await?;
        let versions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_board_versions WHERE org_id = 'local'
             AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(receipts, 1);
        assert_eq!(versions, initial_versions.max(1));
        let version: Option<String> = sqlx::query_scalar(
            "SELECT version FROM factory_board_versions WHERE org_id = 'local'
             AND factory_project_id = $1",
        )
        .bind(PROJECT)
        .fetch_optional(&lab.pool)
        .await?;
        assert!(version.is_some());
        assert_ne!(version.as_deref(), initial_version.as_deref());
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Replay(replayed) if replayed == result
        ));
        lab.finish().await
    }
}
