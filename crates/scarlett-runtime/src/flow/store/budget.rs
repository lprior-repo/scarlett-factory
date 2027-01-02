use sqlx::{PgPool, Postgres, Row, Transaction};

use uuid::Uuid;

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
                         WHEN m.charge_microusd >= 0 THEN m.charge_microusd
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
