use chrono::{DateTime, Utc};
use scarlett_core::daily::{DailyPlan, Measure};
use sqlx::PgPool;

const COUNTS: &str = "WITH classified AS (
    SELECT b.metadata->>'planType' AS class, change.at
    FROM public.factory_board_items b
    CROSS JOIN LATERAL (
        SELECT CASE b.metadata->>'planType'
            WHEN 'aged' THEN min(scarlett.try_timestamptz(s->>'enteredAt')) FILTER (WHERE s->>'stage'='canceled')
            WHEN 'canceled' THEN min(scarlett.try_timestamptz(s->>'enteredAt')) FILTER (WHERE s->>'stage'='canceled')
            ELSE b.created_at END AS at
        FROM jsonb_array_elements(b.stage_history) s
    ) change
    WHERE b.org_id=$1 AND b.factory_project_id=$2
      AND b.metadata->>'planType' IN ('planned','unplanned','canceled','aged')
      AND NOT EXISTS (SELECT 1 FROM public.factory_board_item_tombstones t
        WHERE t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id
          AND t.id=b.id AND t.deleted_at < $5)
)
SELECT class,count(*) FILTER (WHERE at < $4),count(*) FILTER (WHERE at >= $4)
FROM classified WHERE at >= $3 AND at < $5 GROUP BY class";

pub(super) async fn report(
    pool: &PgPool, org: &str, project: &str, prior: DateTime<Utc>, from: DateTime<Utc>, to: DateTime<Utc>,
) -> Result<DailyPlan, sqlx::Error> {
    let rows: Vec<(String, i64, i64)> = sqlx::query_as(COUNTS)
        .bind(org).bind(project).bind(prior).bind(from).bind(to).fetch_all(pool).await?;
    let share = |class| {
        let (previous, current) = rows.iter().find(|(name, ..)| name == class)
            .map_or((0,0), |(_, previous, current)| (*previous,*current));
        let previous_total: i64 = rows.iter().map(|(_, n, _)| n).sum();
        let current_total: i64 = rows.iter().map(|(_, _, n)| n).sum();
        let percent = |count: i64, total: i64| (total > 0).then(|| 100.0 * count as f64 / total as f64);
        Measure::of(&[percent(previous,previous_total),percent(current,current_total)])
    };
    Ok(DailyPlan { planned: share("planned"), unplanned: share("unplanned"), canceled: share("canceled"), aged: share("aged") })
}
