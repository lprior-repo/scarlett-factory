use sqlx::{PgPool, Postgres, Row, Transaction};

use uuid::Uuid;

pub const WAITING_FOR_BUDGET: &str = "waiting-budget";

pub async fn provision_project(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    ceiling: i64,
) -> Result<(), sqlx::Error> {
    assert!(!project.is_empty());
    assert!(ceiling >= 0);
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved, spent)
         VALUES ($1, $2, 0, 0) ON CONFLICT (project_id) DO NOTHING",
    )
    .bind(project)
    .bind(ceiling)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn mark_waiting_for_budget_fenced(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    execution: i32,
    next_seq: i64,
    needed: i64,
) -> Result<bool, sqlx::Error> {
    let rows = sqlx::query(
        "UPDATE flow.run SET status = $1, budget_needed_microusd = $5
         WHERE run_id = $2 AND status IN ('running', $1) AND execution = $3 AND next_seq = $4",
    )
    .bind(WAITING_FOR_BUDGET)
    .bind(run)
    .bind(execution)
    .bind(next_seq)
    .bind(needed)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(rows == 1)
}

pub async fn restore_running_fenced(
    tx: &mut Transaction<'_, Postgres>,
    run_ids: &[Uuid],
    executions: &[i32],
    seqs: &[i64],
) -> Result<(), sqlx::Error> {
    if run_ids.len() != executions.len() || run_ids.len() != seqs.len() {
        return Err(sqlx::Error::Protocol(
            "restore_running_fenced vector length mismatch".into(),
        ));
    }
    sqlx::query(
        "UPDATE flow.run r SET status = 'running', budget_needed_microusd = 0
         FROM unnest($1::uuid[], $2::integer[], $3::bigint[]) AS held(run_id, execution, next_seq)
         WHERE r.run_id = held.run_id AND r.execution = held.execution AND r.next_seq = held.next_seq
           AND r.status = $4",
    )
    .bind(run_ids)
    .bind(executions)
    .bind(seqs)
    .bind(WAITING_FOR_BUDGET)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn requeue_waiting_budget(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let rows = sqlx::query_as::<_, (Uuid, i32, i64)>(
        "WITH affordable AS (
             SELECT r.run_id, b.ceiling - b.reserved - b.spent AS headroom,
                    sum(r.budget_needed_microusd)
                        OVER (PARTITION BY r.project_id ORDER BY r.run_id) AS needed
             FROM flow.run r
             JOIN flow.budget b ON b.project_id = r.project_id
             WHERE r.status = 'waiting-budget'
               AND b.ceiling - b.reserved - b.spent >= r.budget_needed_microusd
         )
         SELECT r.run_id, r.execution, r.next_seq
         FROM flow.run r
         JOIN affordable a USING (run_id)
         WHERE a.needed <= a.headroom AND r.status = 'waiting-budget'
         ORDER BY r.run_id
         LIMIT 100
         FOR UPDATE OF r SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        tx.rollback().await?;
        return Ok(0);
    }
    let run_ids: Vec<Uuid> = rows.iter().map(|(run, _, _)| *run).collect();
    let executions: Vec<i32> = rows.iter().map(|(_, execution, _)| *execution).collect();
    let seqs: Vec<i64> = rows.iter().map(|(_, _, seq)| *seq).collect();
    restore_running_fenced(&mut tx, &run_ids, &executions, &seqs).await?;
    tx.commit().await?;
    Ok(run_ids.len())
}

pub(super) async fn reserve_batch(
    tx: &mut Transaction<'_, Postgres>,
    run_ids: &[Uuid],
    costs: &[i64],
    terminal: &[Uuid],
) -> Result<bool, sqlx::Error> {
    let run_len = run_ids.len();
    let cost_len = costs.len();
    let terminal_len = terminal.len();
    assert!(run_len == cost_len);
    assert!(terminal_len <= run_len);
    if terminal.is_empty() && !costs.iter().any(|cost| *cost > 0) {
        return Ok(true);
    }

    let granted: bool = sqlx::query_scalar(
        "WITH input(run_id, cost) AS (
             SELECT * FROM unnest($1::uuid[], $2::bigint[])
         ), ending AS MATERIALIZED (
             SELECT t.run_id, t.execution, t.first_seq,
                    t.reserved_microusd AS freed,
                    (t.reserved_microusd - COALESCE(sum(s.reserved_microusd), 0)
                     + COALESCE(sum(CASE
                         WHEN s.run_id IS NULL THEN 0::bigint
                         WHEN s.queue <> 'model' THEN s.reserved_microusd
                         WHEN m.run_id IS NULL THEN 0::bigint
                         WHEN m.cost_microusd >= 0 AND NOT EXISTS (
                             SELECT 1 FROM jsonb_array_elements(m.fallback_usage) a
                             WHERE a->'usage'->>'cost_microusd' IS NULL
                         ) THEN m.cost_microusd + COALESCE((
                             SELECT sum((a->'usage'->>'cost_microusd')::bigint)
                             FROM jsonb_array_elements(m.fallback_usage) a
                         ), 0)
                         ELSE s.reserved_microusd
                     END), 0))::bigint AS spend
             FROM flow.record t
             JOIN flow.run r USING (run_id)
             LEFT JOIN flow.step s ON s.run_id = t.run_id AND s.execution = t.execution
                  AND s.record_seq = t.first_seq AND s.reserved_microusd > 0
             LEFT JOIN flow.model_receipt m ON m.run_id = s.run_id
                  AND m.execution = s.execution AND m.firing = s.firing AND m.attempt = s.attempt
             WHERE t.run_id = ANY($3::uuid[])
               AND r.status IN ('success','cancelled','failed','halted')
               AND t.settled_microusd IS NULL AND t.reserved_microusd > 0
             GROUP BY t.run_id, t.execution, t.first_seq, t.reserved_microusd
         ), deltas AS (
             SELECT r.project_id, i.cost, 0::bigint AS freed, 0::bigint AS spend
             FROM input i JOIN flow.run r USING (run_id)
             WHERE i.cost > 0
             UNION ALL
             SELECT r.project_id, 0::bigint, e.freed, e.spend
             FROM ending e JOIN flow.run r USING (run_id)
         ), projects AS (
             SELECT project_id, sum(cost)::bigint AS cost, sum(freed)::bigint AS freed,
                    sum(spend)::bigint AS spend
             FROM deltas GROUP BY project_id
         ), locked AS MATERIALIZED (
             SELECT b.project_id, b.ceiling, b.reserved, b.spent,
                    p.cost, p.freed, p.spend
             FROM projects p
             JOIN flow.budget b ON b.project_id = p.project_id
             ORDER BY b.project_id
             FOR UPDATE
         ), eligible AS (
             SELECT count(*) AS count
             FROM locked
             WHERE cost <= (ceiling - reserved - spent)::numeric
               AND freed <= reserved::numeric + cost
         ), updated AS (
             UPDATE flow.budget b
             SET reserved = b.reserved + l.cost - l.freed,
                 spent = b.spent + l.spend
             FROM locked l, eligible e
             WHERE b.project_id = l.project_id
               AND e.count = (SELECT count(*) FROM projects)
             RETURNING 1
         ), stamped AS (
             UPDATE flow.record t
             SET settled_microusd = e.spend
             FROM ending e
             WHERE t.run_id = e.run_id AND t.execution = e.execution
               AND t.first_seq = e.first_seq
               AND EXISTS (SELECT 1 FROM eligible e2
                           WHERE e2.count = (SELECT count(*) FROM projects))
             RETURNING 1
         )
         SELECT (SELECT count(*) FROM updated) = (SELECT count(*) FROM projects)",
    )
    .bind(run_ids)
    .bind(costs)
    .bind(terminal)
    .fetch_one(&mut **tx)
    .await?;
    Ok(granted)
}

pub async fn remaining(pool: &PgPool, project: &str) -> Result<Option<i64>, sqlx::Error> {
    let project_len = project.len();
    assert!(project_len > 0);
    assert!(project_len <= 4096);
    let row = sqlx::query(
        "SELECT ceiling - reserved - spent AS remaining
         FROM flow.budget
         WHERE project_id = $1",
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    row.map(|row| row.try_get("remaining")).transpose()
}
