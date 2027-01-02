use jiff::Timestamp;
use serde_json::{Value,json};
use sqlx::{Postgres,Transaction};
use uuid::Uuid;
use super::super::cost_control::{CostError,period_bounds,to_db};

pub async fn alerts(tx:&mut Transaction<'_,Postgres>,org:&str,project:Uuid,owner:&str) -> Result<Vec<String>,CostError> {
    Ok(sqlx::query_scalar(ALERTS).bind(org).bind(project).bind(owner).fetch_all(&mut **tx).await?)
}

pub async fn overview(tx:&mut Transaction<'_,Postgres>,org:&str,project:Uuid,owner:&str,at:Timestamp) -> Result<Value,CostError> {
    let (from,to) = period_bounds("daily",at)?;
    let from = to_db(from)?;
    let to = to_db(to)?;
    let ledger:Value = sqlx::query_scalar(LEDGER).bind(org).bind(project).bind(owner).bind(from).bind(to).fetch_one(&mut **tx).await?;
    let limits:Vec<Value> = sqlx::query_scalar(LIMITS).bind(org).bind(project).bind(owner).bind(from).bind(to).fetch_all(&mut **tx).await?;
    let outcomes:Vec<Value> = sqlx::query_scalar(OUTCOMES).bind(org).bind(project).fetch_all(&mut **tx).await?;
    let approvals:Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',a.id,'goal',a.blocked_goal_id,'tier',b.tier,
        'unit',b.unit,'reason',a.reason,'spent',a.spent,'extra',a.requested_limit-a.current_limit,'blocked',a.blocked_work_item_ids,
        'revision',a.revision) FROM factory_cost_approvals a JOIN factory_cost_budgets b ON b.id=a.budget_id AND b.org_id=a.org_id
        WHERE a.org_id=$1 AND a.project_id=$2 AND a.owner_id=$3 AND a.status='pending' AND a.expires_at>now()
        ORDER BY a.created_at LIMIT 100").bind(org).bind(project).bind(owner).fetch_all(&mut **tx).await?;
    Ok(json!({"ledger":ledger,"limits":limits,"outcomes":outcomes,"approvals":approvals,"owner":owner}))
}

const LEDGER: &str = "WITH owned AS (
    SELECT id FROM projects WHERE org_id=$1 AND created_by=$3
      AND EXISTS(SELECT FROM projects WHERE org_id=$1 AND id=$2 AND created_by=$3)
), direct AS (
    SELECT c.project_id,c.call_id,c.goal_id,c.work_item_id,c.tier,c.provider,c.model,c.requested_at,
        max(coalesce(c.price_microusd,CASE WHEN b.unit='microUsd' OR c.budget_id IS NULL THEN c.actual END)) AS price,
        bool_or(c.state='reserved') AS held
    FROM factory_agent_calls c JOIN owned o ON o.id=c.project_id
    LEFT JOIN factory_cost_budgets b ON b.id=c.budget_id AND b.org_id=c.org_id
    WHERE c.org_id=$1 AND c.requested_at>=$4 AND c.requested_at<$5
    GROUP BY c.project_id,c.call_id,c.goal_id,c.work_item_id,c.tier,c.provider,c.model,c.requested_at
), events AS (
    SELECT project_id,goal_id,work_item_id,tier,provider,model,requested_at,price,held,true AS is_call FROM direct
    UNION ALL
    SELECT o.id,d.goal_id,coalesce(w.work_item_id,t.work_item_id),coalesce(d.tier,'unattributed'),t.provider,t.model,
        t.created_at,coalesce(r.true_microusd,t.actual_microusd),t.status='held',true
    FROM factory_work_item_funding_tickets t JOIN owned o ON o.id::text=t.factory_project_id
    LEFT JOIN factory_work_item_funding_reconciliations r ON r.ticket_id=t.ticket_id
    LEFT JOIN factory_cost_dispatch_context d ON d.org_id=t.org_id AND d.project_id=o.id
       AND (d.pending_start_id,d.work_item_generation,d.attempt_ordinal)=(t.pending_start_id,t.work_item_generation,t.attempt_ordinal)
    LEFT JOIN factory_board_items w ON w.org_id=t.org_id AND w.factory_project_id=t.factory_project_id AND w.id::text=t.work_item_id
    WHERE t.org_id=$1 AND t.created_at>=$4 AND t.created_at<$5
    UNION ALL
    SELECT i.project_id,i.goal_id,i.work_item_id,'infrastructure',i.category,'',i.recorded_at,i.microusd,false,false
    FROM factory_infrastructure_charges i JOIN owned o ON o.id=i.project_id
    WHERE i.org_id=$1 AND i.recorded_at>=$4 AND i.recorded_at<$5
), totals AS (
    SELECT CASE grouping(project_id,goal_id,work_item_id) WHEN 7 THEN 'owner' WHEN 3 THEN 'product'
        WHEN 1 THEN 'goal' ELSE 'workItem' END node,goal_id,work_item_id,tier,
        count(*) FILTER (WHERE is_call AND NOT held) AS calls,count(*) FILTER (WHERE held) AS reserved,
        sum(price) AS microusd,count(*) FILTER (WHERE price IS NULL AND NOT held) AS unknown
    FROM events GROUP BY tier,ROLLUP(project_id,goal_id,work_item_id)
    HAVING grouping(project_id)=1 OR project_id=$2
    ORDER BY grouping(project_id,goal_id,work_item_id) DESC,goal_id,work_item_id,tier LIMIT 501
), recent AS (
    SELECT goal_id,work_item_id,tier,provider,model,requested_at,price,held FROM events WHERE project_id=$2
    ORDER BY requested_at DESC LIMIT 100
)
SELECT jsonb_build_object('totals',coalesce((SELECT jsonb_agg(t) FROM totals t),'[]'::jsonb),
    'events',coalesce((SELECT jsonb_agg(r) FROM recent r),'[]'::jsonb))";

const LIMITS: &str = "WITH limits AS (
    SELECT b.id,b.tier,b.goal_id,b.work_item_id,b.limit_amount,b.revision,
        CASE WHEN b.owner_scope THEN 'owner' WHEN b.work_item_id IS NOT NULL THEN 'workItem'
          WHEN b.goal_id IS NOT NULL THEN 'goal' ELSE 'product' END node
    FROM factory_cost_budgets b WHERE b.org_id=$1 AND b.owner_id=$3 AND (b.owner_scope OR b.project_id=$2)
      AND b.unit='calls' AND b.period='daily' AND b.tier IN ('mid','smart')
    ORDER BY b.owner_scope DESC,b.goal_id NULLS FIRST,b.work_item_id NULLS FIRST,b.tier LIMIT 501
), charges AS (
    SELECT c.budget_id,c.state FROM factory_cost_calls c JOIN limits b ON b.id=c.budget_id
     WHERE c.org_id=$1 AND (c.project_id=$2 OR b.node='owner') AND c.requested_at>=$4 AND c.requested_at<$5
    UNION ALL
    SELECT c.budget_id,c.state FROM factory_agent_calls c JOIN limits b ON b.id=c.budget_id
     WHERE c.org_id=$1 AND (c.project_id=$2 OR b.node='owner') AND c.requested_at>=$4 AND c.requested_at<$5
)
SELECT to_jsonb(b)||jsonb_build_object('spent',count(*) FILTER (WHERE c.state='settled'),
    'reserved',count(*) FILTER (WHERE c.state IN ('reserved','expired')))
FROM limits b LEFT JOIN charges c ON c.budget_id=b.id GROUP BY b ORDER BY b.node,b.goal_id,b.work_item_id,b.tier";

const OUTCOMES: &str = "WITH latest AS (
    SELECT DISTINCT ON (s.objective_id,s.key_result_id) s.objective_id,s.key_result_id,s.value,
        s.value-b.value AS delta, s.expected_delta, s.sampled_at
    FROM factory_goal_outcome_samples s LEFT JOIN factory_goal_outcome_samples b ON
        (b.org_id,b.project_id,b.objective_id,b.key_result_id,b.work_item_id,b.commit_id)=
        (s.org_id,s.project_id,s.objective_id,s.key_result_id,s.work_item_id,s.baseline_commit_id)
    WHERE s.org_id=$1 AND s.project_id=$2::uuid::text AND s.baseline_commit_id IS NOT NULL
    ORDER BY s.objective_id,s.key_result_id,s.sampled_at DESC,s.id DESC
)
SELECT to_jsonb(l) FROM latest l ORDER BY l.sampled_at DESC LIMIT 500";

const ALERTS: &str = "WITH latest AS (
    SELECT DISTINCT ON (verified_repository) verified_repository,status,merge_commit_sha FROM scarlett_post_merge_checks
      WHERE org_id=$1 AND project_id=$2::uuid::text AND verified_branch IN ('main','refs/heads/main')
        AND check_kind='specification' AND status IN ('failed','passed') ORDER BY verified_repository,merge_order DESC
), drops AS (
    SELECT DISTINCT ON (s.objective_id,s.key_result_id) s.objective_id,s.key_result_id,s.value-b.value AS delta,
        s.expected_delta,b.value AS baseline
    FROM factory_goal_outcome_samples s JOIN factory_goal_outcome_samples b ON
        (b.org_id,b.project_id,b.objective_id,b.key_result_id,b.work_item_id,b.commit_id)=
        (s.org_id,s.project_id,s.objective_id,s.key_result_id,s.work_item_id,s.baseline_commit_id)
    WHERE s.org_id=$1 AND s.project_id=$2::uuid::text AND s.sampled_at>=now()-interval '24 hours'
    ORDER BY s.objective_id,s.key_result_id,s.sampled_at DESC,s.id DESC
), notices AS (
    SELECT 'Red main: '||coalesce(verified_repository,'repository')||' at '||left(merge_commit_sha,12) AS message FROM latest WHERE status='failed'
    UNION ALL SELECT 'Outcome drop: '||objective_id||' / '||key_result_id||' changed by '||delta::text FROM drops
      WHERE delta*CASE WHEN expected_delta<0 THEN -1 ELSE 1 END < 0
        AND abs(delta)>=greatest(abs(baseline)*0.2,coalesce(abs(expected_delta),0))
    UNION ALL SELECT 'Needs owner: '||coalesce(a.blocked_goal_id,'product')||' — '||a.reason||' ('||b.tier||', +'
       ||(a.requested_limit-a.current_limit)::text||' '||b.unit||')' FROM factory_cost_approvals a
       JOIN factory_cost_budgets b ON b.org_id=a.org_id AND b.id=a.budget_id
       WHERE a.org_id=$1 AND a.project_id=$2 AND a.status='pending' AND a.expires_at>now()
    UNION ALL SELECT 'Overrun on '||t.work_item_id||': '||r.true_microusd::text||' µUSD, reserved '||r.reserved_microusd::text
       FROM factory_work_item_funding_tickets t JOIN factory_work_item_funding_reconciliations r USING(ticket_id)
       WHERE t.org_id=$1 AND t.factory_project_id=$2::uuid::text AND r.true_microusd IS NOT NULL AND r.created_at>=now()-interval '24 hours'
    UNION ALL SELECT 'Budget overrun: '||coalesce(b.goal_id,b.work_item_id,CASE WHEN b.owner_scope THEN 'owner' ELSE 'product' END)
       ||' '||b.tier||' '||b.unit FROM factory_cost_budgets b CROSS JOIN LATERAL (
        SELECT date_trunc(CASE b.period WHEN 'daily' THEN 'day' WHEN 'weekly' THEN 'week' ELSE 'month' END,now(),'UTC') AS start_at
       ) p WHERE b.org_id=$1 AND (b.project_id=$2 OR (b.owner_scope AND b.owner_id=$3))
        AND b.limit_amount < (SELECT coalesce(sum(CASE WHEN b.unit='calls' THEN 1 ELSE v.actual END),0) FROM (
            SELECT c.actual FROM factory_cost_calls c WHERE c.org_id=$1 AND (c.project_id=$2 OR b.owner_scope) AND c.budget_id=b.id
              AND c.requested_at>=p.start_at AND c.state='settled'
            UNION ALL SELECT c.actual FROM factory_agent_calls c WHERE c.org_id=$1 AND (c.project_id=$2 OR b.owner_scope) AND c.budget_id=b.id
              AND c.requested_at>=p.start_at AND c.state='settled') v)
)
SELECT message FROM notices ORDER BY message LIMIT 50";
