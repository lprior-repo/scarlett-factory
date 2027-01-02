use axum::http::HeaderMap;
use chrono::{DateTime, SecondsFormat, Utc};
use scarlett_runtime::agents::phase_runner::WorkItemFacts;
use scarlett_runtime::pg::factory_dispatch_leases::begin_claim_transaction;
use scarlett_runtime::pg::work_item_funding::end_attempts_in;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};

use super::audit_write::{self, Event, record_transition};
use super::feed_events::bump_board_version;
use super::agent_controller::TurnRuntime;

const INGRESS_CONSTRAINT: &str = "factory_rule_ingress_tenant_identity_unique";
const RECEIPT: &str = "SELECT result FROM factory_rule_ingress
    WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3";
const REQUEST_FINGERPRINT: &str = "_requestFingerprint";
const MISSING_ITEM: &str = "_missingItem";
const CANCELED_START: &str = "Canceled because a person moved the work item.";
const CANONICAL_PHASE_REASON: &str =
    "The work item does not have one canonical phase on the requested board.";

/// A run is open for card `b`, or a start is queued that would open one.
macro_rules! run_active {
    () => {
        "(EXISTS (SELECT 1 FROM factory_run_bindings rb WHERE rb.org_id = b.org_id
               AND rb.factory_project_id = b.factory_project_id AND rb.work_item_id = b.id::text
               AND rb.status = 'active'
               AND (EXISTS (SELECT 1 FROM factory_open_runs r WHERE r.binding_id = rb.id::text
                       AND r.closed_at IS NULL)
                   OR EXISTS (SELECT 1 FROM factory_pending_starts p WHERE p.binding_id = rb.id::text
                       AND p.status IN ('pending', 'retry', 'leased'))))
            OR EXISTS (SELECT 1 FROM factory_deferred_decisions d WHERE d.org_id = b.org_id
               AND d.factory_project_id = b.factory_project_id AND d.work_item_id = b.id::text
               AND d.decision->>'type' = 'invokeSkill'
               AND d.status IN ('pending', 'retry', 'leased')))"
    };
}

/// `$7` is whether a person restarts a review, see [`Move::restarts_review`].
/// `$5` is the reporting run's binding, `$6` whether the move starts a run. A person's move that
/// starts no run only needs the card; `commit_once` settles its queued starts itself.
macro_rules! card_query {
    ($columns:literal $(, $lock:literal)?) => {
        concat!("SELECT ", $columns, "
         FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id
              AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid AND b.board = $4
           AND (($5::text IS NULL AND NOT $6) OR (
             NOT EXISTS (SELECT 1 FROM factory_work_item_sources s WHERE s.org_id = b.org_id
               AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id
               AND NOT coalesce(s.source_type = 'pull-request' AND (($7 AND s.role = 'origin')
                   OR (s.role = 'attached'
                       AND s.metadata::jsonb -> 'factoryAuthored' = 'true'::jsonb)), false)
               HAVING count(*) > 1 OR count(*) <> count(*) FILTER (WHERE
                   s.provider = 'beads' AND s.integration_id = 'beads' AND s.source_type = 'issue'
                   AND s.role = 'origin' AND s.external_id LIKE 'issue:beads:%'
                   AND s.workspace_id IS NULL AND s.url IS NULL))
             AND ($5::text IS NULL OR NOT EXISTS (SELECT 1 FROM factory_run_bindings rb WHERE rb.org_id = b.org_id
               AND rb.factory_project_id = b.factory_project_id AND rb.work_item_id = b.id::text
               AND rb.status = 'active' AND rb.id::text <> $5::text))
             AND NOT EXISTS (SELECT 1 FROM factory_work_item_subscriptions s WHERE s.org_id = b.org_id
               AND s.work_item_id = b.id::text)
             AND NOT coalesce(b.metadata ? 'phaseGoal', false)))", $($lock)?)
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
    pub(super) headers: Option<&'a HeaderMap>,
}

impl Move<'_> {
    /// A person may have the change a card was filed for reviewed again. Such a run only reads the
    /// change, so an outside author does not stop it as it would a build.
    fn restarts_review(&self, binding_id: Option<&str>) -> bool {
        binding_id.is_none()
            && self
                .runner
                .is_some_and(|runner| runner["context"] == "review")
    }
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

/// Why a person cannot move the card right now. Nothing is recorded for these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Blocked {
    RunActive,
}

pub(super) enum Outcome {
    OutsideContract,
    Blocked(Blocked),
    Missing,
    Replay(Value),
    Evaluated {
        result: Value,
        changed: bool,
        queued: bool,
        retired_bindings: Vec<RetiredBinding>,
    },
    ConflictingReplay,
    Interrupt(Vec<MoveRun>),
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
    commit_move(
        pool,
        request,
        binding_id,
        None,
        Interrupt::Disabled,
        &allows,
    )
    .await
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

#[derive(Clone, FromRow)]
pub(super) struct MoveRun {
    binding: String,
    session: String,
    thread: String,
    run: String,
    may_stop: bool,
    stopping: bool,
}

#[derive(FromRow)]
struct BindingRunRow {
    binding: String,
    session: String,
    thread: String,
    run: String,
    may_stop: bool,
    stopping: bool,
    is_open: bool,
}

impl From<BindingRunRow> for MoveRun {
    fn from(row: BindingRunRow) -> Self {
        Self {
            binding: row.binding,
            session: row.session,
            thread: row.thread,
            run: row.run,
            may_stop: row.may_stop,
            stopping: row.stopping,
        }
    }
}

#[derive(Clone, Copy)]
enum Interrupt<'a> {
    Disabled,
    Try(&'a TurnRuntime),
    Resume(&'a [MoveRun]),
    TimedOut,
}

pub(super) async fn interruptible_manual(
    pool: &PgPool,
    request: &Move<'_>,
    mode: ManualMove,
    turns: &TurnRuntime,
    wait: std::time::Duration,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    let outcome = commit_move(
        pool,
        request,
        None,
        Some(mode),
        Interrupt::Try(turns),
        &allows,
    )
    .await?;
    let Outcome::Interrupt(runs) = outcome else {
        return Ok(outcome);
    };
    for run in &runs {
        turns.abort_move_run(&run.session, &run.thread, &run.run);
    }
    let ended = tokio::time::timeout(wait, async {
        loop {
            if !open_move_runs(pool, &runs).await?
                && !runs
                    .iter()
                    .any(|run| turns.owns_move_run(&run.session, &run.thread, &run.run))
            {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await;
    let interrupt = match ended {
        Ok(result) => {
            result?;
            Interrupt::Resume(&runs)
        }
        Err(_) => Interrupt::TimedOut,
    };
    commit_move(pool, request, None, Some(mode), interrupt, &allows).await
}

async fn open_move_runs(pool: &PgPool, runs: &[MoveRun]) -> Result<bool, sqlx::Error> {
    let ids: Vec<_> = runs.iter().map(|run| run.run.as_str()).collect();
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_open_runs
                        WHERE kickoff_id = ANY($1) AND ended_at IS NULL AND closed_at IS NULL)",
    )
    .bind(ids)
    .fetch_one(pool)
    .await
}

#[cfg(test)]
pub(super) async fn commit_manual(
    pool: &PgPool,
    request: &Move<'_>,
    mode: ManualMove,
    allows: impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    commit_move(
        pool,
        request,
        None,
        Some(mode),
        Interrupt::Disabled,
        &allows,
    )
    .await
}

async fn commit_move(
    pool: &PgPool,
    request: &Move<'_>,
    binding_id: Option<&str>,
    manual: Option<ManualMove>,
    interrupt: Interrupt<'_>,
    allows: &impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    match commit_once(pool, request, binding_id, manual, interrupt, allows).await {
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
    interrupt: Interrupt<'_>,
    allows: &impl Fn(&str) -> Option<Allowance>,
) -> Result<Outcome, sqlx::Error> {
    let phase_outcome = request.cause == "phase_outcome";
    let mut tx = if phase_outcome {
        begin_claim_transaction(pool).await?
    } else {
        pool.begin().await?
    };
    let Move { org, project, .. } = *request;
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
            .bind(request.runner.is_some())
            .bind(request.restarts_review(binding_id))
            .fetch_optional(&mut *tx)
            .await?;
    let Some((title, stages, snapshot_revision)) = snapshot else {
        return unmovable(tx, request, binding_id).await;
    };
    let Some(from) = stage(&stages) else {
        return refuse_with_code(
            tx,
            request,
            &title,
            None,
            snapshot_revision,
            "invalid_transition",
            CANONICAL_PHASE_REASON,
        )
        .await;
    };
    if binding_id.is_none() && i64::from(snapshot_revision) != request.expected {
        return replay_or_stale(tx, request, title, from, snapshot_revision).await;
    }
    match allows(from) {
        Some(Allowance::Allowed) => {}
        Some(Allowance::Outside) => return Ok(Outcome::OutsideContract),
        Some(Allowance::Refused(reason)) => {
            return refuse_with_code(
                tx,
                request,
                &title,
                Some(from),
                snapshot_revision,
                "invalid_transition",
                &reason,
            )
            .await;
        }
        None => {
            return refuse_with_code(
                tx,
                request,
                &title,
                Some(from),
                snapshot_revision,
                "invalid_transition",
                CANONICAL_PHASE_REASON,
            )
            .await;
        }
    }
    let parks = binding_id.is_none()
        && !matches!(manual, Some(ManualMove::Working))
        && request.runner.is_none()
        && from != request.stage;
    let starts = if parks {
        let Some(starts) = lock_queued_starts(&mut tx, request).await? else {
            return Ok(Outcome::Blocked(Blocked::RunActive));
        };
        starts
    } else {
        QueuedStarts::default()
    };
    if !lock_board(&mut tx, request).await? {
        return Ok(Outcome::OutsideContract);
    }
    let working = matches!(manual, Some(ManualMove::Working));
    if matches!(manual, Some(ManualMove::Working | ManualMove::Terminal))
        && (from != request.stage || request.reenter)
    {
        lock_card_bindings(&mut tx, request).await?;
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
    .bind(request.runner.is_some())
    .bind(request.restarts_review(binding_id))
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
        // A start can commit after the snapshot; a person's move must not be recorded as a missing card.
        if binding_id.is_none() {
            return unmovable(tx, request, binding_id).await;
        }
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
    if parks {
        if !matches!(manual, Some(ManualMove::Terminal))
            && !starts.is_empty()
            && has_open_run(&mut tx, request).await?
        {
            return Ok(Outcome::Blocked(Blocked::RunActive));
        }
        starts
            .cancel(&mut tx, request, &transition, &title, now)
            .await?;
        // An approval or start can commit while this waits for the card, so look again under its lock.
        if has_queued_start(&mut tx, request).await? {
            return Ok(Outcome::Blocked(Blocked::RunActive));
        }
    }

    let moved = from != request.stage;
    let Some(next_revision) = revision.checked_add(i32::from(moved)) else {
        return Ok(Outcome::OutsideContract);
    };
    let entering = moved || request.reenter;
    if matches!(interrupt, Interrupt::TimedOut) {
        return refuse_with_code(
            tx, request, &title, Some(from), revision, "card_busy",
            "The running work was asked to stop, but it did not end in time. The card did not move. Try again after the run ends.",
        ).await;
    }
    let (drained, interruptible);
    let resumed = match interrupt {
        Interrupt::Resume(runs) => {
            interruptible = Vec::new();
            runs
        }
        Interrupt::Try(turns) if working && entering => {
            (drained, interruptible) = active_binding_runs(&mut tx, request, turns).await?;
            drained.as_slice()
        }
        _ => {
            interruptible = Vec::new();
            &[]
        }
    };
    if working && entering && has_busy_binding(&mut tx, request, resumed, true).await? {
        if let Interrupt::Try(turns) = interrupt {
            let runs = interruptible;
            let mut accounted = runs.clone();
            accounted.extend_from_slice(resumed);
            if !runs.is_empty()
                && runs.iter().all(|run| {
                    run.may_stop
                        && (run.stopping
                            || turns.owns_move_run(&run.session, &run.thread, &run.run))
                })
                && !has_busy_binding(&mut tx, request, &accounted, false).await?
            {
                mark_stopping(&mut tx, request, &runs, now).await?;
                if !resumed.is_empty() {
                    retire_interrupted(&mut tx, request, resumed).await?;
                }
                tx.commit().await?;
                return Ok(Outcome::Interrupt(runs));
            }
        }
        return refuse_with_code(
            tx,
            request,
            &title,
            Some(from),
            revision,
            "card_busy",
            "Another run can't start while this card is busy.",
        )
        .await;
    }
    if !resumed.is_empty() {
        retire_interrupted(&mut tx, request, resumed).await?;
    }
    let changed = moved || armed;
    if moved {
        move_history(&mut stage_history, from, request, now);
    }
    let review_reset = moved && manual.is_some();
    if changed {
        sqlx::query(
            "UPDATE factory_board_items SET autonomy_armed_at = NULL,
                 metadata = CASE WHEN $2 AND $8::text = 'canceled' AND metadata->>'planType' = 'planned' THEN
                   jsonb_set((CASE WHEN $7::bool THEN metadata::jsonb - 'reviewRounds' ELSE metadata::jsonb END), '{planType}', to_jsonb('canceled'::text))
                   WHEN $7::bool THEN
                   (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END)
                     - 'reviewRounds'
                   ELSE metadata::jsonb END,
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
        .bind(review_reset)
        .bind(request.stage)
        .execute(&mut *tx)
        .await?;
    }
    let facts = if request.restarts_review(binding_id) {
        reviewed_change(&mut tx, request, &title).await?
    } else {
        local_facts(&title)
    };
    let result = accepted(&transition, &id, next_revision, from, request, facts);
    if !request.revoke_binding(&mut tx, binding_id).await? {
        return Ok(Outcome::OutsideContract);
    }
    let retired_bindings = if matches!(manual, Some(ManualMove::Terminal)) && entering {
        close_manual_bindings(&mut tx, request, now).await?
    } else {
        Vec::new()
    };
    settle(
        tx,
        request,
        from,
        title,
        result,
        now,
        changed,
        retired_bindings,
    )
    .await
}

async fn lock_card_bindings(tx: &mut PgConnection, request: &Move<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT id FROM factory_run_bindings WHERE org_id=$1 AND factory_project_id=$2
           AND work_item_id=$3 AND status='active' ORDER BY id FOR UPDATE",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .execute(tx)
    .await?;
    Ok(())
}

async fn active_binding_runs(
    tx: &mut PgConnection,
    request: &Move<'_>,
    turns: &TurnRuntime,
) -> Result<(Vec<MoveRun>, Vec<MoveRun>), sqlx::Error> {
    let rows: Vec<BindingRunRow> = sqlx::query_as(
        "SELECT b.id::text AS binding, b.session_id AS session, b.thread_id AS thread,
                r.kickoff_id AS run,
                (s.session_id IS NULL OR (s.org_id=$1 AND (s.visibility<>'private' OR s.user_id=$4)))
                   AS may_stop, b.stop_requested_at IS NOT NULL AS stopping, r.is_open
         FROM factory_run_bindings b
         JOIN LATERAL (
             SELECT r.kickoff_id, (r.ended_at IS NULL AND r.closed_at IS NULL) AS is_open
             FROM factory_open_runs r
             WHERE r.binding_id=b.id::text
               AND r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id
               AND r.session_id=b.session_id AND r.thread_id=b.thread_id
               AND ((r.ended_at IS NULL AND r.closed_at IS NULL) OR b.stop_requested_at IS NOT NULL)
             ORDER BY (r.ended_at IS NULL AND r.closed_at IS NULL) DESC, r.created_at DESC, r.kickoff_id DESC
             LIMIT 1
         ) r ON true
         LEFT JOIN source_control_sessions s ON s.session_id=b.session_id
         WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.work_item_id=$3 AND b.status='active'",
    ).bind(request.org).bind(request.project).bind(request.card).bind(request.actor).fetch_all(tx).await?;
    let mut ready = Vec::new();
    let mut interruptible = Vec::new();
    for row in rows {
        if row.is_open {
            interruptible.push(row.into());
        } else if row.may_stop {
            if turns.owns_move_run(&row.session, &row.thread, &row.run) {
                interruptible.push(row.into());
            } else {
                ready.push(row.into());
            }
        }
    }
    Ok((ready, interruptible))
}

async fn mark_stopping(
    tx: &mut PgConnection,
    request: &Move<'_>,
    runs: &[MoveRun],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let bindings: Vec<_> = runs.iter().map(|run| run.binding.as_str()).collect();
    sqlx::query(
        "UPDATE factory_run_bindings SET stop_requested_at=$5
         WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3
           AND id::text=ANY($4) AND status='active' AND stop_requested_at IS NULL",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .bind(bindings)
    .bind(now)
    .execute(tx)
    .await?;
    Ok(())
}

async fn retire_interrupted(
    tx: &mut PgConnection,
    request: &Move<'_>,
    runs: &[MoveRun],
) -> Result<(), sqlx::Error> {
    let bindings: Vec<_> = runs.iter().map(|run| run.binding.as_str()).collect();
    retire_stopped_bindings(tx, request.org, request.project, request.card, &bindings).await?;
    Ok(())
}

pub(super) async fn retire_stopped_bindings(
    tx: &mut PgConnection,
    org: &str,
    project: &str,
    card: &str,
    bindings: &[&str],
) -> Result<bool, sqlx::Error> {
    let (revoked, detached): (bool, bool) = sqlx::query_as(
        "WITH revoked AS (
             UPDATE factory_run_bindings b SET status='revoked', revoked_at=statement_timestamp()
             WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.work_item_id=$3 AND b.id::text=ANY($4)
               AND b.status='active' AND b.stop_requested_at IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM factory_open_runs r WHERE r.binding_id=b.id::text
                   AND r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id
                   AND r.ended_at IS NULL AND r.closed_at IS NULL)
             RETURNING b.id::text AS binding, b.role, b.session_id
         ), kickoffs AS (
             UPDATE factory_pending_starts p SET status='failed', updated_at=statement_timestamp(),
                 lease_owner=NULL, lease_expires_at=NULL, failure_code='binding_unavailable',
                 last_error='Kickoff stopped by card move'
             FROM revoked b WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.binding_id=b.binding
               AND p.status IN ('pending','retry','leased')
         ), detached AS (
             UPDATE factory_board_items c SET sessions=c.sessions - ARRAY(
                 SELECT role FROM revoked WHERE c.sessions->role->>'sessionId'=session_id
             )
             WHERE c.org_id=$1 AND c.factory_project_id=$2 AND c.id::text=$3
               AND EXISTS (SELECT 1 FROM revoked WHERE c.sessions->role->>'sessionId'=session_id)
             RETURNING 1
         )
         SELECT EXISTS (SELECT 1 FROM revoked), EXISTS (SELECT 1 FROM detached)",
    ).bind(org).bind(project).bind(card).bind(bindings).fetch_one(&mut *tx).await?;
    if detached {
        bump_board_version(tx, org, project).await?;
    }
    Ok(revoked)
}

async fn has_busy_binding(
    tx: &mut Transaction<'_, Postgres>,
    request: &Move<'_>,
    resumed: &[MoveRun],
    include_runs: bool,
) -> Result<bool, sqlx::Error> {
    let stopped: Vec<_> = resumed.iter().map(|run| run.binding.as_str()).collect();
    let runs: Vec<_> = resumed.iter().map(|run| run.run.as_str()).collect();
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_open_runs r
         WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.work_item_id=$3
           AND r.ended_at IS NULL AND r.closed_at IS NULL
           AND ($5 OR NOT (r.kickoff_id=ANY($6))))
         OR EXISTS (SELECT 1 FROM factory_run_bindings b
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.work_item_id = $3
           AND b.status = 'active' AND NOT (b.id::text = ANY($4))
           AND EXISTS (SELECT 1 FROM factory_pending_starts p
                       WHERE p.binding_id = b.id::text AND p.status IN ('pending', 'retry', 'leased')))
         OR EXISTS (
             SELECT 1 FROM factory_deferred_decisions d
             WHERE d.org_id=$1 AND d.factory_project_id=$2 AND d.work_item_id=$3
               AND d.status IN ('pending','retry','leased')
               AND (d.decision->>'type'='invokeSkill'
                    OR (d.decision->>'type'='sendMessage' AND d.decision->'prepareBinding'='true'::jsonb))
               AND NOT EXISTS (
                   SELECT 1 FROM factory_pending_starts p
                   WHERE p.org_id=d.org_id AND p.factory_project_id=d.factory_project_id
                     AND p.kickoff_key='decision:' || d.id::text || ':' || d.delivery_generation::text
                     AND (p.binding_id=ANY($4) OR p.status IN ('sent','failed'))
               )
         )",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .bind(stopped)
    .bind(include_runs)
    .bind(runs)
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
         AND status = 'active' AND stop_requested_at IS NULL FOR UPDATE",
    )
    .bind(binding_id)
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(active.is_some())
}

async fn has_open_run(
    connection: &mut PgConnection,
    request: &Move<'_>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_run_bindings rb
         JOIN factory_open_runs r ON r.binding_id = rb.id::text
         WHERE rb.org_id = $1 AND rb.factory_project_id = $2 AND rb.work_item_id = $3
           AND rb.status = 'active' AND r.closed_at IS NULL)",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_one(connection)
    .await
}

async fn has_queued_start(
    connection: &mut PgConnection,
    request: &Move<'_>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_run_bindings rb
         JOIN factory_pending_starts p ON p.binding_id = rb.id::text
         WHERE rb.org_id = $1 AND rb.factory_project_id = $2 AND rb.work_item_id = $3
           AND p.status IN ('pending', 'retry', 'leased'))
         OR EXISTS (SELECT 1 FROM factory_deferred_decisions d
         WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.work_item_id = $3
           AND d.decision->>'type' = 'invokeSkill'
           AND d.status IN ('pending', 'retry', 'leased'))",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_one(connection)
    .await
}

/// `None` when the card does not exist.
async fn run_active(
    connection: &mut PgConnection,
    request: &Move<'_>,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT ",
        run_active!(),
        " FROM factory_board_items b
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid"
    ))
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_optional(connection)
    .await
}

#[derive(Default)]
struct QueuedStarts {
    decisions: Vec<String>,
    starts: Vec<String>,
}

/// Locks the starts queued for the card, or returns `None` when a worker already holds one.
/// A lease that has run out holds nothing: its worker can neither renew nor settle it, and while
/// dispatch is paused no claim takes it over. An open run still blocks the move through `run_active!`.
/// Decisions, then starts, then the card is the order approvals and the dispatcher lock in. Claims
/// skip locked rows, so a claim either committed first and shows as leased here, or finds nothing.
async fn lock_queued_starts(
    connection: &mut PgConnection,
    request: &Move<'_>,
) -> Result<Option<QueuedStarts>, sqlx::Error> {
    let decisions: Vec<(String, bool)> = sqlx::query_as(
        "SELECT d.id::text, d.status = 'leased'
             AND (d.lease_expires_at <= clock_timestamp()) IS NOT TRUE FROM factory_deferred_decisions d
         WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.work_item_id = $3
           AND d.status IN ('pending', 'retry', 'leased')
           AND (d.decision->>'type' = 'invokeSkill' OR EXISTS (
               SELECT 1 FROM factory_pending_starts p WHERE p.org_id = d.org_id
                 AND p.factory_project_id = d.factory_project_id
                 AND p.status IN ('pending', 'retry', 'leased')
                 AND p.kickoff_key = 'decision:' || d.id::text || ':'
                     || COALESCE(d.delivery_generation, 0)::text))
         ORDER BY d.id FOR UPDATE OF d",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_all(&mut *connection)
    .await?;
    let starts: Vec<(String, bool)> = sqlx::query_as(
        "SELECT p.id::text, p.status = 'leased'
             AND (p.lease_expires_at <= clock_timestamp()) IS NOT TRUE FROM factory_pending_starts p
         JOIN factory_run_bindings rb ON rb.id::text = p.binding_id AND rb.org_id = p.org_id
              AND rb.factory_project_id = p.factory_project_id
         WHERE p.org_id = $1 AND p.factory_project_id = $2 AND rb.work_item_id = $3
           AND p.status IN ('pending', 'retry', 'leased')
         ORDER BY p.id FOR UPDATE OF p",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_all(connection)
    .await?;
    if decisions.iter().chain(&starts).any(|(_, held)| *held) {
        return Ok(None);
    }
    let ids = |rows: Vec<(String, bool)>| rows.into_iter().map(|(id, _)| id).collect();
    Ok(Some(QueuedStarts {
        decisions: ids(decisions),
        starts: ids(starts),
    }))
}

impl QueuedStarts {
    fn is_empty(&self) -> bool {
        self.decisions.is_empty() && self.starts.is_empty()
    }

    async fn cancel(
        &self,
        connection: &mut Transaction<'_, Postgres>,
        request: &Move<'_>,
        transition: &str,
        title: &str,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        if self.decisions.is_empty() && self.starts.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE factory_pending_starts SET status = 'failed', failure_code = NULL, last_error = $2,
                 lease_owner = NULL, lease_expires_at = NULL, updated_at = $3 WHERE id = ANY($1::text[]::uuid[])",
        )
        .bind(&self.starts)
        .bind(CANCELED_START)
        .bind(now)
        .execute(&mut **connection)
        .await?;
        // In this transaction, so that starting the card again finds the budget free.
        for start in &self.starts {
            end_attempts_in(connection, start).await?;
        }
        sqlx::query(
            "UPDATE factory_deferred_decisions SET status = 'superseded', failure_code = NULL,
                 lease_owner = NULL, lease_expires_at = NULL, last_error = $2, completed_at = $3, updated_at = $3
             WHERE id = ANY($1::text[]::uuid[])",
        )
        .bind(&self.decisions)
        .bind(CANCELED_START)
        .bind(now)
        .execute(&mut **connection)
        .await?;
        let event = Event {
            org: request.org,
            actor: request.actor,
            project: request.project,
            action: "factory.run.dismissed",
            targets: json!([{"type":"work_item", "id":request.card, "name":title}]),
            metadata: json!({"transitionId":transition, "reason":CANCELED_START,
                "decisions":self.decisions, "starts":self.starts}),
        };
        // The move's own audit event carries the request context under the same transition ID.
        audit_write::record_tx(connection, event, &HeaderMap::new())
            .await
            .map_err(|failure| match failure {
                audit_write::Error::Store(failure) => failure,
                audit_write::Error::Serialize(failure) => {
                    sqlx::Error::Encode(Box::new(failure))
                }
            })
    }
}

/// Explains why `card_query!` returned no card for this move.
async fn unmovable(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    binding_id: Option<&str>,
) -> Result<Outcome, sqlx::Error> {
    if let Some(outcome) = replay_request(&mut tx, request).await? {
        return Ok(outcome);
    }
    match run_active(&mut tx, request).await? {
        None => refuse_absent(tx, request).await,
        Some(true) if binding_id.is_none() => Ok(Outcome::Blocked(Blocked::RunActive)),
        Some(_) => Ok(Outcome::OutsideContract),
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
    reenter: bool,
    item: WorkItemFacts,
) -> Value {
    use scarlett_runtime::agents::phase_runner::{
        Board, BoardPhase, EntryFlags, EntryRule, PhaseRunner, phase_run_decision,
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
    json!(
        phase_run_decision(
            &board,
            stage,
            &rule,
            EntryFlags {
                reenter,
                ..Default::default()
            },
        )
        .as_slice()
    )
}

fn local_facts(title: &str) -> WorkItemFacts {
    WorkItemFacts {
        title: title.into(),
        url: None,
        source: "local".into(),
        metadata: None,
    }
}

/// Names the change a card was filed for, as the review that intake starts does.
async fn reviewed_change(
    tx: &mut PgConnection,
    request: &Move<'_>,
    title: &str,
) -> Result<WorkItemFacts, sqlx::Error> {
    let origin: Option<(String, Option<String>, Option<Value>)> = sqlx::query_as(
        "SELECT s.integration_id || '-pr', s.url, b.metadata::jsonb
         FROM factory_board_items b JOIN factory_work_item_sources s ON s.org_id = b.org_id
             AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid
           AND s.role = 'origin' AND s.source_type = 'pull-request'",
    )
    .bind(request.org)
    .bind(request.project)
    .bind(request.card)
    .fetch_optional(tx)
    .await?;
    Ok(match origin {
        Some((source, url, metadata)) => WorkItemFacts {
            title: title.into(),
            url,
            source,
            metadata,
        },
        None => local_facts(title),
    })
}

fn accepted(
    transition: &str,
    card: &str,
    revision: i32,
    from: &str,
    request: &Move<'_>,
    facts: WorkItemFacts,
) -> Value {
    let human = request.ingress.starts_with("human:");
    let message = format!(
        "This work was moved from the {from} stage to the {} stage.",
        request.stage
    );
    let decisions = if human && from == request.stage && !request.reenter {
        json!([])
    } else if let Some(runner) = request.runner {
        let mut decisions = phase_decisions(
            runner,
            request.stage,
            from,
            request.ingress,
            request.reenter,
            facts,
        );
        if human && decisions.get(0).is_some() {
            decisions[0]["precedingMessage"] = json!(message);
        }
        decisions
    } else if human && from != request.stage {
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

#[allow(clippy::too_many_arguments)]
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
    let evaluation = record_evaluation(&mut tx, request, &result, now).await?;
    let mut queued = false;
    if let Some(decision) = result["decisions"].get(0) {
        // A person's move is only accepted while no run is open or queued, so its stage message has
        // no reader: keep it as a settled record instead of leaving the card in the run queue.
        queued = decision["type"] != "sendMessage";
        let decision_id = scarlett_runtime::adapters::work_plan_admission::insert(&mut tx, scarlett_runtime::adapters::work_plan_admission::Decision {
            org: request.org, project: request.project, evaluation: &evaluation,
            work_item: result["itemId"].as_str(), identity: decision["idempotencyKey"].as_str().unwrap_or_default(),
            source: None, chain: &json!([]), actor: None, decision,
            status: if queued { "pending" } else { "succeeded" }, now, completed: !queued,
        }).await?;
        if queued {
            queued = sqlx::query_scalar("SELECT status='pending' FROM factory_deferred_decisions WHERE id=$1::uuid")
                .bind(decision_id).fetch_one(&mut *tx).await?;
        }
    }
    if changed {
        bump_board_version(&mut *tx, request.org, request.project).await?;
    }
    if from != request.stage || request.reenter {
        audit_move(
            &mut tx,
            request,
            Some(from),
            Some(&title),
            result["revision"].as_i64(),
            &result,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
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
    audit_move(
        &mut tx,
        request,
        Some(from),
        Some(&title),
        Some(revision.into()),
        &result,
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
        changed: false,
        queued: false,
        retired_bindings: Vec::new(),
    })
}

async fn refuse_with_code(
    mut tx: Transaction<'_, Postgres>,
    request: &Move<'_>,
    title: &str,
    from: Option<&str>,
    revision: i32,
    code: &str,
    reason: &str,
) -> Result<Outcome, sqlx::Error> {
    let (transition, now): (String, DateTime<Utc>) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let result = rejected(&transition, request.card, code, reason);
    record_evaluation(&mut tx, request, &result, now).await?;
    audit_move(
        &mut tx,
        request,
        from,
        Some(title),
        Some(revision.into()),
        &result,
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Evaluated {
        result,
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
    let result = rejected(
        &transition,
        request.card,
        "invalid_transition",
        "Work item not found.",
    );
    record_receipt(&mut tx, request, &result, now, true).await?;
    audit_move(&mut tx, request, None, None, None, &result).await?;
    tx.commit().await?;
    Ok(result)
}

async fn audit_move(
    tx: &mut PgConnection,
    request: &Move<'_>,
    from: Option<&str>,
    title: Option<&str>,
    revision: Option<i64>,
    result: &Value,
) -> Result<(), sqlx::Error> {
    let transition = result["transitionId"]
        .as_str()
        .ok_or_else(|| sqlx::Error::Protocol("transition receipt has no ID".into()))?;
    let actor_type = if request.actor.starts_with("agent:") {
        "agent"
    } else {
        "human"
    };
    let mut metadata = json!({
        "transitionId":transition, "ingressType":actor_type, "cause":request.cause,
        "configVersion":"factory-self-hosted-v1", "to":request.stage,
    });
    if let Some(from) = from {
        metadata["from"] = json!(from);
    }
    if let Some(revision) = revision {
        metadata["revision"] = json!(revision);
    }
    if request.reenter {
        metadata["reenter"] = json!(true);
    }
    let action = if result["status"] == "accepted" {
        "factory.work_item.stage_moved"
    } else {
        metadata["code"] = result["code"].clone();
        metadata["reason"] = result["reason"].clone();
        "factory.work_item.transition_rejected"
    };
    let mut target = json!({"type":"work_item", "id":request.card});
    if let Some(title) = title {
        target["name"] = json!(title);
    }
    let event = Event {
        org: request.org,
        actor: request.actor,
        project: request.project,
        action,
        targets: json!([target]),
        metadata,
    };
    record_transition(tx, event, transition, request.headers, actor_type)
        .await
        .map_err(|failure| match failure {
            super::audit_write::Error::Store(error) => error,
            super::audit_write::Error::Serialize(error) => {
                sqlx::Error::Protocol(error.to_string())
            }
        })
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
    let _ = super::work_item_card_update::exit_stage(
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
    entries.push(super::work_item_card_update::stage_entry(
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

    #[test]
    fn review_transition_records_both_additional_skills() {
        let runner = json!({"context":"review","skill":"factory-review"});
        let decisions = phase_decisions(
            &runner, "review", "building", "human:test", false, local_facts("Fixture"),
        );
        assert_eq!(decisions[0]["skillName"], "factory-review");
        assert_eq!(decisions[0]["additionalSkills"], json!(["test-reviewer", "architectural-drift"]));
    }

    #[test]
    fn contract_transition_records_selected_skill() {
        let runner = json!({"context":"work","skill":"rust-contract"});
        let decisions = phase_decisions(
            &runner, "contract", "planning", "human:test", false, local_facts("Fixture"),
        );
        assert_eq!(decisions[0]["skillName"], "rust-contract");
        assert_eq!(decisions[0]["type"], "invokeSkill");
    }

    #[test]
    fn phase_decisions_skip_same_stage_without_reenter() {
        let runner = json!({"context":"work","skill":"factory-plan"});
        assert_eq!(
            phase_decisions(
                &runner,
                "planning",
                "planning",
                "human:test",
                false,
                local_facts("Fixture")
            ),
            json!([])
        );
    }

    #[test]
    fn phase_decisions_reenter_same_stage_invokes_skill_with_resume() {
        let runner = json!({"context":"work","skill":"factory-plan"});
        let decisions = phase_decisions(
            &runner,
            "planning",
            "planning",
            "human:test",
            true,
            local_facts("Fixture"),
        );
        assert_eq!(decisions[0]["type"], "invokeSkill");
        assert_eq!(decisions[0]["cancelInFlight"], true);
        assert_eq!(decisions[0]["resume"], true);
        assert_eq!(decisions[0].get("startsAfterOwnMove"), None);
    }

    #[test]
    fn phase_decisions_cross_stage_starts_after_move_without_reentry() {
        let runner = json!({"context":"work","skill":"factory-plan"});
        let decisions = phase_decisions(
            &runner,
            "planning",
            "intake",
            "human:test",
            false,
            local_facts("Fixture"),
        );
        assert_eq!(decisions[0]["type"], "invokeSkill");
        assert_eq!(decisions[0]["startsAfterOwnMove"], true);
        assert_eq!(decisions[0].get("cancelInFlight"), None);
        assert_eq!(decisions[0].get("resume"), None);
    }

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
            headers: None,
        }
    }

    async fn assert_outside(
        lab: Lab,
        request: &Move<'_>,
        allows: impl Fn(&str) -> Option<Allowance>,
    ) -> Result<(), Box<dyn Error>> {
        assert_unrecorded(lab, request, allows, |outcome| {
            matches!(outcome, Outcome::OutsideContract)
        })
        .await
    }

    async fn assert_unrecorded(
        lab: Lab,
        request: &Move<'_>,
        allows: impl Fn(&str) -> Option<Allowance>,
        expected: impl Fn(&Outcome) -> bool,
    ) -> Result<(), Box<dyn Error>> {
        let outcome = commit_manual(&lab.pool, request, ManualMove::Resting, allows).await?;
        assert!(expected(&outcome));
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress WHERE identity = $1")
                .bind(request.ingress)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(receipts, 0);
        lab.finish().await
    }

    async fn wait_for_blocked(pool: &PgPool) -> Result<(), sqlx::Error> {
        for _ in 0..500 {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
                     AND wait_event_type = 'Lock' AND state = 'active')",
            )
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Err(sqlx::Error::PoolTimedOut)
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
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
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
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(state, (json!(["held"]), "active".into(), None));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn queued_starts_block_working_moves_but_are_retired_by_terminal_moves()
    -> Result<(), Box<dyn Error>> {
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
        let terminal = Move {
            stage: "done",
            ..request("queued-terminal", 1, 3)
        };
        assert!(matches!(
            commit_manual(&lab.pool, &terminal, ManualMove::Terminal, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { result, changed: true, retired_bindings, .. }
                if result["stage"] == "done" && retired_bindings.len() == 1 && !retired_bindings[0].has_open_run
        ));
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT kickoff_key, status FROM factory_pending_starts WHERE binding_id = $1 ORDER BY kickoff_key",
        ).bind(BINDING).fetch_all(&lab.pool).await?;
        assert_eq!(
            rows,
            vec![
                ("kickoff".into(), "failed".into()),
                ("retry".into(), "failed".into())
            ]
        );
        use scarlett_runtime::pg::factory_dispatch_leases::{LeaseClaim, claim_pending_starts};
        let now_ms = Utc::now().timestamp_millis() + 1_000;
        assert!(
            claim_pending_starts(
                &lab.pool,
                LeaseClaim {
                    owner_id: "test-worker",
                    now_ms,
                    lease_expires_at_ms: now_ms + 60_000,
                    limit: 2,
                }
            )
            .await?
            .is_empty()
        );
        lab.finish().await
    }

    /// A start and its decision, both leased until `lease`, and a grant of 100 with one call of
    /// unknown charge.
    async fn seed_leased_start(
        pool: &PgPool,
        run_closed: bool,
        lease: &str,
    ) -> Result<(), sqlx::Error> {
        seed(pool, r#"["queued"]"#, None, 3).await?;
        bind_run(pool, run_closed, "leased").await?;
        sqlx::raw_sql(&format!(
            "UPDATE factory_pending_starts SET lease_owner = 'worker', lease_expires_at = {lease};
             INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                 work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                 available_at, lease_owner, lease_expires_at, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', '{PROJECT}', 'evaluation', '{CARD}', 'key', '[]',
                 '{{\"type\":\"invokeSkill\"}}', 'leased', 1, now(), 'worker', {lease}, now(), now());
             INSERT INTO factory_work_item_funding (org_id, factory_project_id, work_item_id,
                 limit_microusd, reserved_microusd) VALUES ('local', '{PROJECT}', '{CARD}', 100, 100);
             INSERT INTO factory_work_item_funding_reservations (pending_start_id, org_id,
                 factory_project_id, work_item_id, work_item_generation, attempt_ordinal, lease_owner,
                 claim_generation, granted_microusd, remaining_microusd)
             SELECT id, 'local', '{PROJECT}', '{CARD}', 1, 1, 'worker', 1, 100, 70
             FROM factory_pending_starts;
             INSERT INTO factory_work_item_funding_tickets (ticket_id, pending_start_id, org_id,
                 factory_project_id, work_item_id, work_item_generation, attempt_ordinal, lease_owner,
                 claim_generation, call_number, provider, model, scope, reserved_microusd, status)
             SELECT gen_random_uuid(), id, 'local', '{PROJECT}', '{CARD}', 1, 1, 'worker', 1, 1,
                 'provider', 'model', 'scope', 30, 'unknown' FROM factory_pending_starts"
        ))
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn own_database() -> Result<(replay_db_rs::ReplayDb, PgPool), Box<dyn Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        Ok((db, pool))
    }

    /// Work left leased by a process that died before its run opened. While dispatch is paused no
    /// claim recovers it, so a person's move has to.
    #[tokio::test]
    async fn a_move_cancels_a_start_whose_lease_expired_and_returns_its_grant()
    -> Result<(), Box<dyn Error>> {
        let (_db, pool) = own_database().await?;
        seed_leased_start(&pool, true, "now() - interval '1 second'").await?;
        let outcome = commit_manual(
            &pool,
            &request("dead-lease", 1, 3),
            ManualMove::Resting,
            |_| Some(Allowance::Allowed),
        )
        .await?;
        assert!(matches!(&outcome, Outcome::Evaluated { changed: true, .. }));
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT status, lease_owner FROM factory_pending_starts
             UNION ALL SELECT status, lease_owner FROM factory_deferred_decisions
             WHERE decision->>'type' = 'invokeSkill'",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            rows,
            [("failed".to_owned(), None), ("superseded".to_owned(), None)]
        );
        // Read at once: no maintenance has run. Only the unknown charge stays reserved.
        let funding: (i64, String, i64) = sqlx::query_as(
            "SELECT f.reserved_microusd, r.status, r.remaining_microusd
             FROM factory_work_item_funding f, factory_work_item_funding_reservations r",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(funding, (30, "released".to_owned(), 0));
        Ok(())
    }

    #[tokio::test]
    async fn a_move_does_not_cancel_a_live_lease_or_an_open_run() -> Result<(), Box<dyn Error>> {
        for (run_closed, lease) in [
            (true, "now() + interval '1 minute'"),
            (false, "now() - interval '1 second'"),
        ] {
            let (_db, pool) = own_database().await?;
            seed_leased_start(&pool, run_closed, lease).await?;
            let outcome = commit_manual(
                &pool,
                &request("held-lease", 1, 3),
                ManualMove::Resting,
                |_| Some(Allowance::Allowed),
            )
            .await?;
            assert!(
                matches!(outcome, Outcome::Blocked(Blocked::RunActive)),
                "{lease}"
            );
            let kept: (String, i64) = sqlx::query_as(
                "SELECT p.status, f.reserved_microusd
                 FROM factory_pending_starts p, factory_work_item_funding f",
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(kept, ("leased".to_owned(), 100), "{lease}");
        }
        Ok(())
    }

    /// A claim takes the expired lease over while the move waits for the row.
    #[tokio::test]
    async fn a_reclaim_that_commits_first_keeps_its_start() -> Result<(), Box<dyn Error>> {
        let (_db, pool) = own_database().await?;
        seed_leased_start(&pool, true, "now() - interval '1 second'").await?;
        let mut claim = pool.begin().await?;
        sqlx::query(
            "UPDATE factory_pending_starts SET lease_owner = 'next', claim_generation = 2,
                 lease_expires_at = now() + interval '1 minute'",
        )
        .execute(&mut *claim)
        .await?;
        let reclaim = async {
            wait_for_blocked(&pool).await?;
            claim.commit().await
        };
        let request = request("reclaim-race", 1, 3);
        let (outcome, reclaimed) = tokio::join!(
            commit_manual(&pool, &request, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            )),
            reclaim
        );
        reclaimed?;
        assert!(matches!(outcome?, Outcome::Blocked(Blocked::RunActive)));
        let start: (String, Option<String>) =
            sqlx::query_as("SELECT status, lease_owner FROM factory_pending_starts")
                .fetch_one(&pool)
                .await?;
        assert_eq!(start, ("leased".to_owned(), Some("next".to_owned())));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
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
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn finished_run_does_not_block_queueing_a_working_move() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_bound_runner").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, true, "sent").await?;
        sqlx::query("INSERT INTO factory_work_plan_admissions (org_id,factory_project_id,work_item_id,plan_revision) VALUES ('local',$1,$2,'previous-plan')")
            .bind(PROJECT).bind(CARD).execute(&lab.pool).await?;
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
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn agent_move_is_still_refused_while_another_seat_is_bound() -> Result<(), Box<dyn Error>>
    {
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
            commit_with_binding(&lab.pool, &request, Some(&reporting), |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::OutsideContract
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn older_goal_and_subscription_block_only_a_move_that_starts_a_run()
    -> Result<(), Box<dyn Error>> {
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
        let runner = json!({"skill": "factory-plan", "context": "work"});
        let starting = Move {
            runner: Some(&runner),
            ..request("legacy-goal-starts", 1, 3)
        };
        assert!(matches!(
            commit_manual(&lab.pool, &starting, ManualMove::Working, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::OutsideContract
        ));
        sqlx::query(
            "INSERT INTO factory_work_item_subscriptions (id, org_id, factory_project_id,
                 work_item_id, session_id, thread_id, resource_id, user_id, reason, created_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'session', 'thread', 'resource', 'local',
                 'manual', now())",
        )
        .bind(PROJECT)
        .bind(CARD)
        .execute(&lab.pool)
        .await?;
        assert!(matches!(
            commit_manual(&lab.pool, &request("legacy-parks", 1, 3), ManualMove::Resting, |_| Some(Allowance::Allowed)).await?,
            Outcome::Evaluated { result, changed: true, .. } if result["status"] == "accepted"
        ));
        sqlx::query("UPDATE factory_board_items SET metadata = NULL WHERE id = $1::uuid")
            .bind(CARD)
            .execute(&lab.pool)
            .await?;
        let starting = Move {
            stage: "queued",
            runner: Some(&runner),
            ..request("legacy-subscription-starts", 1, 4)
        };
        assert!(matches!(
            commit_manual(&lab.pool, &starting, ManualMove::Working, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::OutsideContract
        ));
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress WHERE identity = $1")
                .bind(starting.ingress)
                .fetch_one(&lab.pool)
                .await?;
        assert_eq!(receipts, 0);
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn only_a_pull_request_opened_by_the_factory_lets_its_card_start_a_run()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_own_pull_request").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        sqlx::query(
            "INSERT INTO factory_work_item_sources
                (id, org_id, factory_project_id, work_item_id, provider, integration_id,
                 source_type, external_id, source_key, url, key, state, labels, metadata, role,
                 revision, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'github', 'github', 'pull-request',
                 'pull-request:github-pr:7', 'github:pull-request:github-pr:7',
                 'https://github.com/o/r/pull/7', '#7', 'open', '[]'::jsonb, '{}'::jsonb,
                 'attached', 1, now(), now())",
        )
        .bind(PROJECT)
        .bind(WORK)
        .execute(&lab.pool)
        .await?;
        let runner = json!({"skill": "factory-review", "context": "review"});
        let starting = Move {
            runner: Some(&runner),
            ..request("own-pull-request-starts", 1, 3)
        };
        assert!(matches!(
            commit_manual(&lab.pool, &starting, ManualMove::Working, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::OutsideContract
        ));
        sqlx::query("UPDATE factory_work_item_sources SET metadata = '{\"factoryAuthored\":true}'")
            .execute(&lab.pool)
            .await?;
        assert!(matches!(
            commit_manual(&lab.pool, &starting, ManualMove::Working, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::Evaluated { result, changed: true, queued: true, .. }
                if result["status"] == "accepted"
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn a_person_can_restart_the_review_of_an_outside_change_but_not_build_it()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_restart_review").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        sqlx::query(
            "INSERT INTO factory_work_item_sources
                (id, org_id, factory_project_id, work_item_id, provider, integration_id,
                 source_type, external_id, source_key, url, key, state, labels, metadata, role,
                 revision, created_at, updated_at)
             VALUES (gen_random_uuid(), 'local', $1, $2, 'gitlab', 'gitlab', 'pull-request',
                 'pull-request:gitlab-pr:2', 'gitlab:pull-request:gitlab-pr:2',
                 'https://gitlab.com/o/r/-/merge_requests/2', 'o/r!2', 'open', '[]'::jsonb,
                 '{}'::jsonb, 'origin', 1, now(), now())",
        )
        .bind(PROJECT)
        .bind(WORK)
        .execute(&lab.pool)
        .await?;
        let build = json!({"skill": "factory-build", "context": "work"});
        let building = Move {
            runner: Some(&build),
            ..request("outside-change-builds", 1, 3)
        };
        assert!(matches!(
            commit_manual(&lab.pool, &building, ManualMove::Working, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::OutsideContract
        ));
        let review = json!({"skill": "factory-review", "context": "review"});
        let reviewing = Move {
            runner: Some(&review),
            ..request("outside-change-review", 1, 3)
        };
        let Outcome::Evaluated {
            result,
            queued: true,
            ..
        } = commit_manual(&lab.pool, &reviewing, ManualMove::Working, |_| {
            Some(Allowance::Allowed)
        })
        .await?
        else {
            return Err("the review was not queued".into());
        };
        assert_eq!(
            result["decisions"][0]["arguments"],
            "Work item (https://gitlab.com/o/r/-/merge_requests/2)"
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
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
        let outcome = commit_manual(&lab.pool, &request, ManualMove::Resting, |_| {
            Some(Allowance::Allowed)
        })
        .await?;
        let result = match outcome {
            Outcome::Evaluated {
                result,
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
        let conflicting = Move {
            stage: "done",
            ..request
        };
        assert!(matches!(
            commit_manual(&lab.pool, &conflicting, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::ConflictingReplay
        ));
        assert_eq!(
            replay(&mut *lab.pool.acquire().await?, "local", PROJECT, ingress).await?,
            Some(result)
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn absent_card_has_typed_replay_without_public_marker() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_absent_card").await? else {
            return Ok(());
        };
        let request = request("barrier-absent-card", 1, 3);
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::Missing
        ));
        assert!(matches!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            ))
            .await?,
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
        let conflicting = Move {
            stage: "done",
            ..request
        };
        assert!(matches!(
            commit_manual(&lab.pool, &conflicting, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            ))
            .await?,
            Outcome::ConflictingReplay
        ));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn outside_allowance_on_the_snapshot_stage_is_outside_the_contract()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_snapshot_outside_allowance").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        let ingress = "barrier-outside-allowance";
        assert_outside(lab, &request(ingress, 1, 3), |_| Some(Allowance::Outside)).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn bound_agent_move_outside_allowance_does_not_record_receipt()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_outside_allowance").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        bind_run(&lab.pool, false, "sent").await?;
        let request = Move {
            cause: "phase_outcome",
            ..request("outside-agent-allowance", 1, 3)
        };
        assert!(matches!(
            commit_with_binding(&lab.pool, &request, Some(BINDING), |_| Some(
                Allowance::Outside
            ))
            .await?,
            Outcome::OutsideContract
        ));
        assert!(
            replay(
                &mut *lab.pool.acquire().await?,
                "local",
                PROJECT,
                request.ingress
            )
            .await?
            .is_none()
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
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
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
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
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn board_version_failure_rolls_back_move_and_receipt_for_retry()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_board_version_retry").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        let before: (
            Value,
            Value,
            i32,
            DateTime<Utc>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        ) = sqlx::query_as(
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
        assert!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            ))
            .await
            .is_err()
        );
        let after: (
            Value,
            Value,
            i32,
            DateTime<Utc>,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        ) = sqlx::query_as(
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
        let outcome = commit_manual(&lab.pool, &request, ManualMove::Resting, |_| {
            Some(Allowance::Allowed)
        })
        .await?;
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

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn a_start_between_the_snapshot_and_the_lock_is_not_a_missing_card()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_start_race").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"["queued"]"#, None, 3).await?;
        let mut gate = lab.pool.begin().await?;
        sqlx::query("SELECT id FROM factory_boards WHERE id = $1::uuid FOR UPDATE")
            .bind(BOARD)
            .fetch_one(&mut *gate)
            .await?;
        let request = request("start-race", 1, 3);
        let start = async {
            wait_for_blocked(&lab.pool).await?;
            bind_run(&lab.pool, false, "leased").await?;
            gate.commit().await
        };
        let (outcome, started) = tokio::join!(
            commit_manual(&lab.pool, &request, ManualMove::Resting, |_| Some(
                Allowance::Allowed
            )),
            start
        );
        started?;
        assert!(matches!(outcome?, Outcome::Blocked(Blocked::RunActive)));
        let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_rule_ingress")
            .fetch_one(&lab.pool)
            .await?;
        assert_eq!(receipts, 0);
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn a_manual_move_off_review_resets_the_review_rounds() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("transition_review_rounds").await? else {
            return Ok(());
        };
        seed(
            &lab.pool,
            r#"["execute"]"#,
            Some(r#"{"openPullRequestNumber":7,"pullRequestHeadSha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","reviewRounds":3,"reviewFindings":"lib.rs is wrong","reviewVerdict":"request changes","reviewedPullRequestNumber":7,"reviewedHeadSha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#),
            3,
        ).await?;
        assert!(matches!(
            commit_manual(
                &lab.pool,
                &request("rounds-reset", 1, 3),
                ManualMove::Working,
                |_| Some(Allowance::Allowed)
            )
            .await?,
            Outcome::Evaluated { changed: true, .. }
        ));
        let metadata: Value =
            sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(&lab.pool)
                .await?;
        assert!(
            metadata.get("reviewRounds").is_none(),
            "reviewRounds survived a manual move off the review stage: {metadata}"
        );
        assert_eq!(metadata["reviewFindings"], "lib.rs is wrong");
        lab.finish().await
    }
}
