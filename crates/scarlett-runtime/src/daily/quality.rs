use chrono::{DateTime, Utc};
use scarlett_core::controller_action::{ClauseEvidence, ControllerAction, QualityAction, QualityReport};
use sqlx::{PgPool, types::Json};

#[derive(sqlx::FromRow)]
struct Row {
    run_id: String,
    work_item_id: String,
    cause: String,
    action: Json<ControllerAction>,
    clause: Option<String>,
    cost_usd: Option<f64>,
    terminal: bool,
    first_signal_ms: Option<i64>,
}

pub(super) async fn report(pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> sqlx::Result<QualityReport> {
    let actions = sqlx::query_as::<_, Row>("WITH failures AS (
        SELECT e.run_id,e.work_item_id,COALESCE(q.cause,e.failure_class,'unclassified') AS cause,
            COALESCE(to_jsonb(q.action),e.detail->'controllerAction') AS action,q.clause,e.cost_usd::float8 AS cost_usd,
            COALESCE(q.terminal,false) AS terminal,e.at,
            (SELECT (extract(epoch FROM (min(o.measured_at)-s.at))*1000)::bigint
             FROM factory_gate_observations o WHERE o.org_id=$1 AND o.project_id=$2
             AND o.task_id=q.task_id AND o.generation=q.generation AND o.measured_at>=s.at AND o.measured_at<$4) AS first_signal_ms
        FROM scarlett.event e LEFT JOIN factory_quality_actions q ON q.org_id=e.org_id
             AND q.project_id=e.factory_project_id AND q.run_id=e.run_id
        LEFT JOIN scarlett.event s ON s.org_id=e.org_id AND s.factory_project_id=e.factory_project_id
             AND s.run_id=e.run_id AND s.kind='run_start'
        WHERE e.org_id=$1 AND e.factory_project_id=$2 AND e.kind='run_end' AND e.outcome='error'
             AND e.at>=$3 AND e.at<$4 AND (q.run_id IS NOT NULL OR e.detail ? 'controllerAction')
        UNION ALL SELECT c.run_id::text,COALESCE(c.work_item_id,c.merge_commit_sha),c.check_kind,
             to_jsonb(q.action),q.clause_id,NULL,true,q.created_at,NULL
        FROM scarlett_post_merge_quality_actions q JOIN scarlett_post_merge_checks c
          ON c.org_id=q.org_id AND c.project_id=q.project_id AND c.id=q.source_check_id
        WHERE q.org_id=$1 AND q.project_id=$2 AND q.created_at>=$3 AND q.created_at<$4
    ) SELECT * FROM failures ORDER BY at DESC,run_id LIMIT 256")
        .bind(org).bind(project).bind(from).bind(to).fetch_all(pool).await?
        .into_iter().map(|r| QualityAction { run_id:r.run_id, work_item_id:r.work_item_id, cause:r.cause,
            action:r.action.0, clause:r.clause, cost_usd:r.cost_usd, terminal:r.terminal, first_signal_ms:r.first_signal_ms }).collect();
    let readings: Vec<(String,String,Option<String>)> = sqlx::query_as("WITH latest AS (
        SELECT DISTINCT ON (task_id,repository,package,sensor) task_id,clause,level,passed,generation,measured_at
        FROM factory_gate_observations WHERE org_id=$1 AND project_id=$2 AND measured_at>=$3 AND measured_at<$4
         AND clause IS NOT NULL ORDER BY task_id,repository,package,sensor,generation DESC,measured_at DESC,request_id DESC
    ), ranked AS (
        SELECT *,max(generation) OVER (PARTITION BY task_id,clause) current_generation FROM latest
    ) SELECT task_id::text,clause,CASE WHEN bool_and(passed) THEN
        (array_agg(level ORDER BY array_position(ARRAY['proven','model_checked','fuzzed','property_tested','tested'],level)))[1] END
        FROM ranked WHERE generation=current_generation GROUP BY task_id,clause ORDER BY max(measured_at) DESC,task_id,clause LIMIT 256")
        .bind(org).bind(project).bind(from).bind(to).fetch_all(pool).await?;
    let evidence = readings.into_iter().map(|(task,clause,level)| {
        let level = level.map(|v| v.parse().map_err(|_| sqlx::Error::Protocol("invalid verification level".into()))).transpose()?;
        Ok(ClauseEvidence { task, clause, level })
    }).collect::<sqlx::Result<Vec<_>>>()?;
    let repeated_interventions = sqlx::query_scalar("SELECT cause FROM factory_quality_actions WHERE org_id=$1 AND project_id=$2
        AND occurred_at>=$3::timestamptz-interval '7 days' AND occurred_at<$3
        AND action IN ('open_contract_decision','request_budget_approval','escalate','reconsider_outcome')
        GROUP BY cause HAVING count(DISTINCT task_id)>1 ORDER BY count(*) DESC,cause LIMIT 16")
        .bind(org).bind(project).bind(to).fetch_all(pool).await?;
    let priority = crate::pg::factory_quality_priority::activity(pool,org,project,from,to).await?;
    Ok(QualityReport { actions, evidence, repeated_interventions, priority })
}
