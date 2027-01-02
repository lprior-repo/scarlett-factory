use chrono::{DateTime,Utc};
use scarlett_core::daily::BetActivity;
use sqlx::PgPool;

pub(super) async fn report(pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<BetActivity, sqlx::Error> {
    let (confirmed, partial, refuted, inconclusive, returned) = sqlx::query_as(
        "WITH bets AS (
           SELECT DISTINCT ON (l.work_item_id) l.work_item_id,l.merge_commit_sha,l.landed_at,
             c.metadata->>'objectiveId' AS objective,c.metadata->>'keyResultId' AS result
           FROM public.factory_work_item_landings l JOIN LATERAL (
             SELECT metadata FROM public.factory_board_items b WHERE b.org_id=l.org_id AND b.factory_project_id=l.factory_project_id
              AND b.work_item_id=l.work_item_id AND nullif(b.metadata->>'hypothesis','') IS NOT NULL ORDER BY id LIMIT 1
           ) c ON true WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.landed_at < $4
           ORDER BY l.work_item_id,l.landed_at,l.run_id
        ), verdicts AS (
           SELECT bets.work_item_id, s.id AS sample_id, greatest(bets.landed_at,s.sampled_at,b.sampled_at) AS at,
             CASE WHEN s.expected_delta IS NULL OR s.expected_delta=0 OR b.value IS NULL OR s.budget_met IS NULL THEN 'inconclusive'
             WHEN sign(s.expected_delta)*(s.value-b.value)<=0 THEN 'refuted'
             WHEN abs(s.value-b.value)<abs(s.expected_delta) OR NOT s.budget_met THEN 'partial'
             ELSE 'confirmed' END AS verdict
           FROM bets LEFT JOIN public.factory_goal_outcome_samples s
              ON s.org_id=$1 AND s.project_id=$2 AND s.work_item_id=bets.work_item_id AND s.commit_id=bets.merge_commit_sha
              AND s.objective_id=bets.objective AND s.key_result_id=bets.result AND s.sampled_at < $4
           LEFT JOIN public.factory_goal_outcome_samples b ON (b.org_id,b.project_id,b.objective_id,b.key_result_id,b.work_item_id,b.commit_id)
             = (s.org_id,s.project_id,s.objective_id,s.key_result_id,s.work_item_id,s.baseline_commit_id) AND b.sampled_at < $4
           WHERE greatest(bets.landed_at,s.sampled_at,b.sampled_at) >= $3
               OR EXISTS (SELECT 1 FROM public.factory_goal_failure_work f JOIN public.factory_board_items card
                   ON card.org_id=f.org_id AND card.factory_project_id=f.project_id AND card.work_item_id=f.work_item_id::text
                   WHERE f.org_id=$1 AND f.project_id=$2 AND f.result_key='refuted:' || s.id::text
                     AND card.created_at >= $3 AND card.created_at < $4)
        ) SELECT count(*) FILTER (WHERE at >= $3 AND verdict='confirmed'),count(*) FILTER (WHERE at >= $3 AND verdict='partial'),
            count(*) FILTER (WHERE at >= $3 AND verdict='refuted'), count(*) FILTER (WHERE at >= $3 AND verdict='inconclusive'),
            ARRAY(SELECT v.work_item_id FROM verdicts v JOIN public.factory_goal_failure_work f
              ON f.org_id=$1 AND f.project_id=$2 AND f.result_key='refuted:' || v.sample_id::text
              JOIN public.factory_board_items card ON card.org_id=f.org_id AND card.factory_project_id=f.project_id
                AND card.work_item_id=f.work_item_id::text AND card.created_at < $4
              WHERE v.verdict='refuted' AND (v.at >= $3 OR card.created_at >= $3)
              GROUP BY v.work_item_id ORDER BY v.work_item_id LIMIT 50)
        FROM verdicts",
    ).bind(org).bind(project).bind(from).bind(to).fetch_one(pool).await?;
    Ok(BetActivity { confirmed, partial, refuted, inconclusive, returned })
}
