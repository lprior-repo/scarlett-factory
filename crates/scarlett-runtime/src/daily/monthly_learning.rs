use chrono::{DateTime, Utc};
use sqlx::PgPool;

pub async fn close_month(pool: &PgPool, org: &str, project: &str, day: chrono::NaiveDate) -> Result<(), super::DailyError> {
    use chrono::Datelike;
    let end = day.with_day(1).ok_or(crate::goals::GoalReadError::InvalidReportingPeriod)?;
    let start = end.pred_opt().and_then(|day| day.with_day(1)).ok_or(crate::goals::GoalReadError::InvalidReportingPeriod)?;
    let from = start.and_time(chrono::NaiveTime::MIN).and_utc();
    let to = end.and_time(chrono::NaiveTime::MIN).and_utc();
    refit(pool, org, project, from, to).await?;
    super::improvement_work::create_for_month(pool,org,project,from,to).await?;
    Ok(())
}

pub async fn refit(pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let changed = sqlx::query("WITH measured AS (
        SELECT l.task_type,l.repo_area,l.difficulty,l.starting_tier,l.landing_tier,l.attempts,l.cost_usd,
            COALESCE(sum(GREATEST(0,sign(s.expected_delta)*(s.value-b.value))),0) AS movement
        FROM factory_work_item_landings l
        LEFT JOIN factory_goal_outcome_samples s ON s.org_id=l.org_id AND s.project_id=l.factory_project_id
            AND s.work_item_id=l.work_item_id AND s.commit_id=l.merge_commit_sha AND s.budget_met IS TRUE
        LEFT JOIN factory_goal_outcome_samples b ON b.org_id=s.org_id AND b.project_id=s.project_id
            AND b.work_item_id=s.work_item_id AND b.objective_id=s.objective_id AND b.key_result_id=s.key_result_id AND b.commit_id=s.baseline_commit_id
        WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.landed_at >= $3 AND l.landed_at < $4
            AND l.costs_complete AND l.cost_usd IS NOT NULL AND l.task_type IS NOT NULL AND l.repo_area IS NOT NULL
            AND l.cost_usd>=0 AND l.attempts>0 AND btrim(l.task_type)<>'' AND btrim(l.repo_area)<>''
            AND ((l.difficulty='routine' AND l.starting_tier='cheap')
              OR (l.difficulty='moderate' AND l.starting_tier IN ('cheap','mid'))
              OR (l.difficulty='hard' AND l.starting_tier='smart'))
            AND EXISTS (SELECT 1 FROM scarlett_post_merge_checks c WHERE c.org_id=l.org_id AND c.project_id=l.factory_project_id
                AND c.run_id=l.run_id AND c.merge_commit_sha=l.merge_commit_sha AND c.status='passed' AND c.work_item_id=l.work_item_id
                AND c.result->>'comparisonRecorded'='true')
        GROUP BY l.org_id,l.factory_project_id,l.work_item_id,l.run_id
    ), candidates AS (
        SELECT task_type,repo_area,difficulty,starting_tier,count(*) AS samples,sum(attempts) AS tries,
            count(*) FILTER (WHERE array_position(ARRAY['cheap','mid','smart'],landing_tier) >
                array_position(ARRAY['cheap','mid','smart'],starting_tier)) AS escalations,
            sum(cost_usd) AS spend,sum(movement) AS points,sum(cost_usd)/NULLIF(sum(movement),0) AS outcome_cost
        FROM measured GROUP BY task_type,repo_area,difficulty,starting_tier
    ), chosen AS (
        SELECT DISTINCT ON (task_type,repo_area,difficulty) * FROM candidates WHERE outcome_cost IS NOT NULL
        ORDER BY task_type,repo_area,difficulty,outcome_cost,CASE starting_tier WHEN 'cheap' THEN 0 WHEN 'mid' THEN 1 ELSE 2 END
    ), proposals AS (
        SELECT c.*,COALESCE((SELECT m.starting_tier FROM factory_monthly_routing m
            WHERE m.org_id=$1 AND m.project_id=$2 AND m.task_type=c.task_type AND m.repo_area=c.repo_area
            AND m.difficulty=c.difficulty AND m.decision='accepted' AND m.month_end<$4
            ORDER BY m.month_end DESC LIMIT 1),CASE WHEN c.difficulty='hard' THEN 'smart' ELSE 'cheap' END) AS incumbent
        FROM chosen c
    ) INSERT INTO factory_monthly_routing (org_id,project_id,task_type,repo_area,difficulty,month_end,starting_tier,outcome_cost,period_start,incumbent,comparisons)
    SELECT $1,$2,p.task_type,p.repo_area,p.difficulty,$4,p.starting_tier,p.outcome_cost,$3,p.incumbent,
        jsonb_agg(jsonb_build_object('tier',a.starting_tier,'samples',a.samples,'tries',a.tries,'escalations',a.escalations,
            'spendUsd',a.spend,'points',a.points,'outcomeCost',a.outcome_cost) ORDER BY a.starting_tier)
    FROM proposals p JOIN candidates a USING (task_type,repo_area,difficulty)
    WHERE p.starting_tier<>p.incumbent
    GROUP BY p.task_type,p.repo_area,p.difficulty,p.starting_tier,p.outcome_cost,p.incumbent
    HAVING bool_or(a.starting_tier=p.incumbent AND (a.outcome_cost IS NULL OR a.outcome_cost>p.outcome_cost))
    ON CONFLICT (org_id,project_id,task_type,repo_area,difficulty,month_end) DO UPDATE SET
        period_start=EXCLUDED.period_start,incumbent=EXCLUDED.incumbent,comparisons=EXCLUDED.comparisons,
        starting_tier=EXCLUDED.starting_tier,outcome_cost=EXCLUDED.outcome_cost
        WHERE factory_monthly_routing.period_start IS NULL AND factory_monthly_routing.decision='pending'")
        .bind(org).bind(project).bind(from).bind(to).execute(pool).await?;
    Ok(changed.rows_affected())
}
