use sqlx::{Postgres, Transaction};
use super::store::RunScope;

pub(super) async fn record(tx: &mut Transaction<'_, Postgres>, scope: &RunScope, sha: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,landing_tier,attempts,cost_usd,costs_complete,landed_at,lane,size,planned,difficulty,task_type,repo_area,starting_tier) \
        SELECT b.org_id,b.factory_project_id,b.work_item_id,$3,$4, \
        (SELECT e.detail->>'tier' FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.work_item_id AND e.kind='run_start' AND e.run_id=$5 ORDER BY e.id DESC LIMIT 1), \
        (SELECT count(*) FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.work_item_id AND e.kind='run_start'), \
        (SELECT sum(e.cost_usd) FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.work_item_id AND e.kind='run_end'), \
        (SELECT count(*) > 0 AND bool_and(e.cost_usd IS NOT NULL) FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.work_item_id AND e.kind='run_end'), now(), NULLIF(b.board,''), NULLIF(b.metadata->>'size',''), b.metadata->>'planType'='planned', b.metadata->>'difficulty', COALESCE(b.metadata->>'taskType',b.metadata->>'flowItem'), NULLIF(b.metadata->>'repoArea',''), b.metadata->>'startTier' \
        FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND EXISTS (SELECT 1 FROM factory_work_item_sources s JOIN scarlett_api_run_pull_requests p ON p.org_id=s.org_id AND p.project_id=s.factory_project_id AND p.run_id=$3 AND p.state='link' AND lower(s.url)=lower(p.html_url) WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id AND s.provider='github' AND s.source_type='pull-request' AND s.metadata->'factoryAuthored'='true'::jsonb) \
        ON CONFLICT (org_id,factory_project_id,work_item_id,run_id) DO NOTHING")
        .bind(&scope.org_id).bind(&scope.project_id).bind(scope.run_id).bind(sha).bind(&scope.external_id).execute(&mut **tx).await?;
    Ok(())
}
