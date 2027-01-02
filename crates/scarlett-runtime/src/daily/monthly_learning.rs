use chrono::{DateTime, Utc};
use sqlx::PgPool;

pub async fn close_month(pool: &PgPool, org: &str, project: &str, day: chrono::NaiveDate) -> Result<(), super::DailyError> {
    let (from,to) = super::reviews::monthly_bounds(day, &Utc).ok_or(crate::goals::GoalReadError::InvalidReportingPeriod)?;
    refit(pool, org, project, from, to).await?;
    Ok(())
}

pub async fn refit(pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let changed = sqlx::query("WITH measured AS (
        SELECT l.task_type,l.repo_area,l.difficulty,l.starting_tier,l.cost_usd,
            COALESCE(sum(GREATEST(0,sign(s.expected_delta)*(s.value-b.value))),0) AS movement
        FROM factory_work_item_landings l
        LEFT JOIN factory_goal_outcome_samples s ON s.org_id=l.org_id AND s.project_id=l.factory_project_id
            AND s.work_item_id=l.work_item_id AND s.commit_id=l.merge_commit_sha AND s.budget_met IS TRUE
        LEFT JOIN factory_goal_outcome_samples b ON b.org_id=s.org_id AND b.project_id=s.project_id
            AND b.work_item_id=s.work_item_id AND b.objective_id=s.objective_id AND b.key_result_id=s.key_result_id AND b.commit_id=s.baseline_commit_id
        WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.landed_at >= $3 AND l.landed_at < $4
            AND l.costs_complete AND l.cost_usd IS NOT NULL AND l.task_type IS NOT NULL AND l.repo_area IS NOT NULL
            AND l.difficulty IN ('routine','moderate','hard') AND l.starting_tier IN ('cheap','mid','smart')
            AND EXISTS (SELECT 1 FROM scarlett_post_merge_checks c WHERE c.org_id=l.org_id AND c.project_id=l.factory_project_id
                AND c.run_id=l.run_id AND c.merge_commit_sha=l.merge_commit_sha AND c.status='passed' AND c.work_item_id=l.work_item_id
                AND c.result->>'comparisonRecorded'='true')
        GROUP BY l.org_id,l.factory_project_id,l.work_item_id,l.run_id
    ), candidates AS (
        SELECT task_type,repo_area,difficulty,starting_tier,sum(cost_usd)/sum(movement) AS outcome_cost
        FROM measured GROUP BY task_type,repo_area,difficulty,starting_tier HAVING sum(movement)>0
    ), chosen AS (
        SELECT DISTINCT ON (task_type,repo_area,difficulty) * FROM candidates
        ORDER BY task_type,repo_area,difficulty,outcome_cost,CASE starting_tier WHEN 'cheap' THEN 0 WHEN 'mid' THEN 1 ELSE 2 END
    ) INSERT INTO factory_monthly_routing (org_id,project_id,task_type,repo_area,difficulty,month_end,starting_tier,outcome_cost)
    SELECT $1,$2,task_type,repo_area,difficulty,$4,starting_tier,outcome_cost FROM chosen
    ON CONFLICT (org_id,project_id,task_type,repo_area,difficulty,month_end) DO UPDATE
        SET starting_tier=EXCLUDED.starting_tier,outcome_cost=EXCLUDED.outcome_cost
        WHERE (factory_monthly_routing.starting_tier,factory_monthly_routing.outcome_cost) IS DISTINCT FROM (EXCLUDED.starting_tier,EXCLUDED.outcome_cost)")
        .bind(org).bind(project).bind(from).bind(to).execute(pool).await?;
    Ok(changed.rows_affected())
}
