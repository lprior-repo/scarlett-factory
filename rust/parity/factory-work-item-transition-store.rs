use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};

use super::factory_board_reads::split_requires_original;
use super::factory_work_item_parent;

const INGRESS_CONSTRAINT: &str = "factory_rule_ingress_tenant_identity_unique";
const RECEIPT: &str = "SELECT result FROM factory_rule_ingress
    WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3";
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
               AND rb.status = 'active' AND ($5::text IS NULL OR rb.id::text <> $5))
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

#[derive(FromRow)]
struct Legacy {
    title: String,
    board: Option<String>,
    #[sqlx(json)]
    stages: Value,
    #[sqlx(json)]
    stage_history: Vec<Value>,
    revision: i32,
    armed: bool,
    eligible: bool,
}

pub(super) enum Outcome {
    OutsideContract,
    /// A person asked to move a card out of a working or terminal phase
    /// while an agent run still holds it. Nothing was recorded.
    RunActive,
    Replay(Value),
    Rejected {
        result: Value,
        from: String,
        title: String,
    },
    Evaluated {
        result: Value,
        from: Option<String>,
        title: Option<String>,
        changed: bool,
        queued: bool,
    },
}

pub(super) enum Allowance {
    Allowed,
    /// Allowed only when no agent run holds the card: an active run binding
    /// or a run-starting decision that has not settled yet.
    AllowedWhenIdle,
    Refused(String),
    Outside,
}

pub(super) async fn replay(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    ingress: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(RECEIPT)
        .bind(org)
        .bind(project)
        .bind(ingress)
        .fetch_optional(connection)
        .await
}

pub(super) async fn commit(
    pool: &PgPool,
    request: &Move<'_>,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    commit_with_binding(pool, request, None, allows).await
}

pub(super) async fn commit_with_binding(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    match commit_once(pool, request, binding_id, &allows).await {
        Err(failure @ sqlx::Error::Database(_))
            if failure
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::constraint)
                == Some(INGRESS_CONSTRAINT) =>
        {
            replay(
                &mut *pool.acquire().await?,
                request.org,
                request.project,
                request.ingress,
            )
            .await?
            .map(Outcome::Replay)
            .ok_or(failure)
        }
        result => result,
    }
}

async fn commit_once(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    allows: &impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    if split_requires_original()
        && let Some(outcome) = commit_legacy(pool, request, binding_id, allows).await?
    {
        return Ok(outcome);
    }
    let mut tx = pool.begin().await?;
    let Move {
        org,
        project,
        ingress,
        ..
    } = *request;
    if let Some(result) = replay(&mut tx, org, project, ingress).await? {
        return Ok(Outcome::Replay(result));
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
            if binding_id.is_none() && run_holds_card(&mut tx, request, false).await? {
                return Ok(Outcome::RunActive);
            }
            return Ok(Outcome::OutsideContract);
        }
        return refuse_absent(tx, request).await;
    };
    let Some(from) = stage(&stages) else {
        return refuse(tx, request, title, None, CANONICAL_PHASE_REASON).await;
    };
    let needs_idle = match verdict(from, allows) {
        Ok(needs_idle) => needs_idle,
        Err(None) => return Ok(Outcome::OutsideContract),
        Err(Some(_)) if i64::from(snapshot_revision) != request.expected => {
            return stale_before_verdict(tx, request, title, from, snapshot_revision).await;
        }
        Err(Some(reason)) => return refuse(tx, request, title, Some(from), &reason).await,
    };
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
        return refuse_vanished(tx, request, from, title).await;
    };
    let Some(current) = stage(&stages) else {
        return Ok(Outcome::OutsideContract);
    };
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    if i64::from(revision) != request.expected {
        return Ok(Outcome::Evaluated {
            result: stale(&transition, request.card, revision, current),
            from: Some(from.to_owned()),
            title: Some(title),
            changed: false,
            queued: false,
        });
    }
    if current != from {
        return Ok(Outcome::OutsideContract);
    }
    if needs_idle && run_holds_card(&mut tx, request, true).await? {
        return Ok(Outcome::RunActive);
    }

    let moved = from != request.stage;
    let Some(next_revision) = revision.checked_add(i32::from(moved)) else {
        return Ok(Outcome::OutsideContract);
    };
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
    settle(tx, request, from, title, result, now, changed).await
}

async fn commit_legacy(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    allows: &impl Fn(&str) -> Option<Allowance>,
) -> Result<Option<Outcome>, sqlx::Error> {
    let table_exists: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !table_exists {
        return Ok(None);
    }
    let (_guard, mut tx) =
        factory_work_item_parent::begin(pool, request.org, request.project).await?;
    if let Some(result) = replay(&mut tx, request.org, request.project, request.ingress).await? {
        return Ok(Some(Outcome::Replay(result)));
    }
    if !lock_active_binding(&mut tx, request, binding_id).await? {
        return Ok(Some(Outcome::OutsideContract));
    }
    let legacy: Option<Legacy> = sqlx::query_as(LEGACY_CARD)
        .bind(request.org)
        .bind(request.project)
        .bind(request.card)
        .bind(binding_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(Legacy {
        title,
        board,
        stages,
        mut stage_history,
        revision,
        armed,
        eligible,
    }) = legacy
    else {
        return Ok(None);
    };
    if !eligible || board.as_deref() != Some(request.board) {
        return Ok(Some(Outcome::OutsideContract));
    }
    let Some(from) = stage(&stages) else {
        return refuse(tx, request, title, None, CANONICAL_PHASE_REASON)
            .await
            .map(Some);
    };
    let needs_idle = match verdict(from, allows) {
        Ok(needs_idle) => needs_idle,
        Err(None) => return Ok(Some(Outcome::OutsideContract)),
        Err(Some(_)) if i64::from(revision) != request.expected => {
            return Ok(Some(
                stale_before_verdict(tx, request, title, from, revision).await?,
            ));
        }
        Err(Some(reason)) => {
            return Ok(Some(refuse(tx, request, title, Some(from), &reason).await?));
        }
    };
    if !lock_board(&mut tx, request).await? {
        return Ok(Some(Outcome::OutsideContract));
    }
    if needs_idle && run_holds_card(&mut tx, request, true).await? {
        return Ok(Some(Outcome::RunActive));
    }
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    if i64::from(revision) != request.expected {
        return Ok(Some(Outcome::Evaluated {
            result: stale(&transition, request.card, revision, from),
            from: Some(from.to_owned()),
            title: Some(title),
            changed: false,
            queued: false,
        }));
    }
    let moved = from != request.stage;
    let Some(next_revision) = revision.checked_add(i32::from(moved)) else {
        return Ok(Some(Outcome::OutsideContract));
    };
    let changed = moved || armed;
    if moved {
        move_history(&mut stage_history, from, request, now);
    }
    if changed {
        sqlx::query(
            "UPDATE work_items SET autonomy_armed_at = NULL,
                 stages = CASE WHEN $2 THEN $3::jsonb ELSE stages END,
                 stage_history = CASE WHEN $2 THEN $4::jsonb ELSE stage_history END,
                 revision = $5, updated_at = CASE WHEN $2 THEN $6 ELSE updated_at END
             WHERE org_id = $7 AND factory_project_id = $8 AND id = $1::uuid",
        )
        .bind(request.card)
        .bind(moved)
        .bind(json!([request.stage]))
        .bind(sqlx::types::Json(stage_history))
        .bind(next_revision)
        .bind(now)
        .bind(request.org)
        .bind(request.project)
        .execute(&mut *tx)
        .await?;
    }
    let result = accepted(
        &transition,
        request.card,
        next_revision,
        from,
        request,
        &title,
    );
    if !request.revoke_binding(&mut tx, binding_id).await? {
        return Ok(Some(Outcome::OutsideContract));
    }
    settle(tx, request, from, title, result, now, changed)
        .await
        .map(Some)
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

const LEGACY_CARD: &str = "SELECT w.title, w.board, w.stages, w.stage_history, w.revision,
    w.autonomy_armed_at IS NOT NULL AS armed,
    w.external_source IS NULL
    AND NOT EXISTS (SELECT 1 FROM factory_work_item_sources s WHERE s.org_id = w.org_id
        AND s.factory_project_id = w.factory_project_id AND s.work_item_id = w.id::text)
    AND NOT EXISTS (SELECT 1 FROM factory_run_bindings rb WHERE rb.org_id = w.org_id
        AND rb.factory_project_id = w.factory_project_id AND rb.work_item_id = w.id::text
        AND rb.status = 'active' AND ($4::text IS NULL OR rb.id::text <> $4))
    AND NOT EXISTS (SELECT 1 FROM factory_work_item_subscriptions s WHERE s.org_id = w.org_id
        AND s.work_item_id = w.id::text)
    AND NOT coalesce(w.metadata::jsonb ? 'phaseGoal', false) AS eligible
 FROM work_items w
 WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid
   AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id = w.org_id AND b.id = w.id)
   AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id = w.org_id AND t.id = w.id)
 FOR UPDATE OF w";

/// `Ok(true)` when the move is allowed only while no agent run holds the card.
fn verdict(
    from: &str,
    allows: &impl Fn(&str) -> Option<Allowance>,
) -> Result<bool, Option<String>> {
    match allows(from) {
        Some(Allowance::Allowed) => Ok(false),
        Some(Allowance::AllowedWhenIdle) => Ok(true),
        Some(Allowance::Outside) => Err(None),
        Some(Allowance::Refused(reason)) => Err(Some(reason)),
        None => Err(Some(CANONICAL_PHASE_REASON.to_owned())),
    }
}

/// Whether an agent run holds the card: an active run binding or, when
/// `pending` is set, a run-starting decision that has not been delivered yet.
async fn run_holds_card(
    connection: &mut PgConnection,
    request: &Move<'_>,
    pending: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_run_bindings WHERE org_id = $1
             AND factory_project_id = $2 AND work_item_id = $3 AND status = 'active')
         OR ($4 AND EXISTS (SELECT 1 FROM factory_deferred_decisions WHERE org_id = $1
             AND factory_project_id = $2 AND work_item_id = $3
             AND status IN ('pending', 'retry', 'leased')
             AND (decision->>'type' = 'invokeSkill' OR decision->'prepareBinding' = 'true'::jsonb)))",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .bind(pending)
    .fetch_one(connection)
    .await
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
    item: mastra_agent::phase_runner::WorkItemFacts,
) -> Value {
    use mastra_agent::phase_runner::{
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
            mastra_agent::phase_runner::WorkItemFacts {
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
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
        from: Some(from.to_owned()),
        title: Some(title),
        changed,
        queued,
    })
}

async fn stale_before_verdict(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    title: String,
    from: &str,
    revision: i32,
) -> Result<Outcome, sqlx::Error> {
    let transition: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *tx)
        .await?;
    Ok(Outcome::Evaluated {
        result: stale(&transition, request.card, revision, from),
        from: Some(from.to_owned()),
        title: Some(title),
        changed: false,
        queued: false,
    })
}

async fn refuse(
    tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    title: String,
    from: Option<&str>,
    reason: &str,
) -> Result<Outcome, sqlx::Error> {
    let result = record_refusal(tx, request, reason).await?;
    Ok(Outcome::Evaluated {
        result,
        from: from.map(str::to_owned),
        title: Some(title),
        changed: false,
        queued: false,
    })
}

async fn refuse_absent(
    tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
) -> Result<Outcome, sqlx::Error> {
    let result = record_missing_card(tx, request).await?;
    Ok(Outcome::Evaluated {
        result,
        from: None,
        title: None,
        changed: false,
        queued: false,
    })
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
    let result = json!({"status":"rejected", "transitionId":transition, "itemId":request.card,
        "code":"invalid_transition", "reason":"Work item not found."});
    record_receipt(&mut tx, request, &result, now).await?;
    tx.commit().await?;
    Ok(result)
}

async fn record_refusal(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    reason: &str,
) -> Result<Value, sqlx::Error> {
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let result = json!({"status":"rejected", "transitionId":transition, "itemId":request.card,
        "code":"invalid_transition", "reason":reason});
    record_evaluation(&mut tx, request, &result, now).await?;
    tx.commit().await?;
    Ok(result)
}

async fn refuse_vanished(
    tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    from: &str,
    title: String,
) -> Result<Outcome, sqlx::Error> {
    let result = record_missing_card(tx, request).await?;
    Ok(Outcome::Rejected {
        result,
        from: from.to_owned(),
        title,
    })
}

async fn record_receipt(
    connection: &mut PgConnection,
    request: &Move<'_>,
    result: &Value,
    now: DateTime<Utc>,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) RETURNING id::text",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.ingress)
    .bind(result)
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
    let ingress = record_receipt(connection, request, result, now).await?;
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
    if let Some(entry) = entries.iter_mut().rev().find_map(|entry| {
        let object = entry.as_object_mut()?;
        (object.get("stage").and_then(Value::as_str) == Some(from)
            && !object.contains_key("exitedAt"))
        .then_some(object)
    }) {
        entry.insert("exitedAt".to_owned(), json!(timestamp));
        entry.insert("exitedBy".to_owned(), json!(request.actor));
    }
    entries.push(json!({"stage":request.stage, "enteredAt":timestamp, "by":request.actor}));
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
            runner: None,
        }
    }

    async fn assert_outside(
        lab: Lab,
        request: &Move<'_>,
        allows: impl Fn(&str) -> Option<Allowance>,
    ) -> Result<(), Box<dyn Error>> {
        let outcome = commit(&lab.pool, request, allows).await?;
        assert!(matches!(outcome, Outcome::OutsideContract));
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress WHERE identity = $1")
                .bind(request.ingress)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(receipts, 0);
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
        let outcome = commit(&lab.pool, &request, |_| Some(Allowance::Allowed)).await?;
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
            commit(&lab.pool, &request, |_| Some(Allowance::Allowed)).await?,
            Outcome::Replay(replayed) if replayed == result
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn outside_allowance_on_the_snapshot_stage_is_outside_the_contract()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_outside_allowance").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        let ingress = "barrier-outside-allowance";
        assert_outside(lab, &request(ingress, 1, 3), |_| Some(Allowance::Outside)).await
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

    async fn bind_run(pool: &PgPool, status: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'build', 'run-thread', 'run-resource',
                 'run-thread', 'main', $3, now())",
        )
        .bind(PROJECT)
        .bind(CARD)
        .bind(status)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn defer(pool: &PgPool, decision: &str, status: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                 work_item_id, idempotency_key, causal_chain, decision, status, attempts, available_at, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, 'evaluation', $2, gen_random_uuid()::text,
                 '[]'::jsonb, $3::jsonb, $4, 0, now(), now(), now())",
        )
        .bind(PROJECT)
        .bind(CARD)
        .bind(decision)
        .bind(status)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn assert_run_active(lab: Lab, ingress: &str) -> Result<(), Box<dyn Error>> {
        let before: (Value, i32) =
            sqlx::query_as("SELECT stages, revision FROM factory_board_items WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(&lab.pool)
                .await?;
        let outcome = commit(&lab.pool, &request(ingress, 1, 3), |_| {
            Some(Allowance::AllowedWhenIdle)
        })
        .await?;
        assert!(matches!(outcome, Outcome::RunActive));
        let after: (Value, i32) =
            sqlx::query_as("SELECT stages, revision FROM factory_board_items WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(after, before);
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress WHERE identity = $1")
                .bind(ingress)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(receipts, 0);
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn move_out_of_a_working_stage_waits_for_an_active_run() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_active_run").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, "active").await?;
        assert_run_active(lab, "barrier-active-run").await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn move_out_of_a_working_stage_waits_for_a_queued_run_start() -> Result<(), Box<dyn Error>>
    {
        let Some(lab) = Lab::open("transition_queued_run").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        defer(&lab.pool, r#"{"type":"invokeSkill"}"#, "pending").await?;
        assert_run_active(lab, "barrier-queued-run").await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn move_out_of_a_working_stage_goes_through_once_runs_end() -> Result<(), Box<dyn Error>>
    {
        let Some(lab) = Lab::open("transition_idle_card").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, "revoked").await?;
        defer(&lab.pool, r#"{"type":"invokeSkill"}"#, "succeeded").await?;
        defer(&lab.pool, r#"{"type":"notify"}"#, "pending").await?;
        let outcome = commit(&lab.pool, &request("barrier-idle-card", 1, 3), |_| {
            Some(Allowance::AllowedWhenIdle)
        })
        .await?;
        assert!(matches!(outcome, Outcome::Evaluated { changed: true, .. }));
        let stages: Value =
            sqlx::query_scalar("SELECT stages FROM factory_board_items WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(stages, json!(["held"]));
        lab.finish().await
    }
}
