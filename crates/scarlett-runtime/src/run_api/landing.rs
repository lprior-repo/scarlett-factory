use sqlx::{Postgres, Transaction};
use super::store::RunScope;

pub(super) async fn record(tx: &mut Transaction<'_, Postgres>, scope: &RunScope, sha: &str, landed_at_ms: i64) -> Result<(), sqlx::Error> {
    insert(tx,&scope.org_id,&scope.project_id,scope.run_id,sha,landed_at_ms,None).await
}

pub(super) async fn record_card(tx: &mut Transaction<'_,Postgres>, org: &str, project: &str, run: uuid::Uuid, sha: &str, card: uuid::Uuid) -> sqlx::Result<()> {
    insert(tx,org,project,run,sha,jiff::Timestamp::now().as_millisecond(),Some(card)).await
}

async fn insert(tx: &mut Transaction<'_,Postgres>, org: &str, project: &str, run: uuid::Uuid, sha: &str, landed_at_ms: i64, card: Option<uuid::Uuid>) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,merge_commit_sha,landing_tier,route_variant,attempts,cost_usd,costs_complete,landed_at,lane,size,planned,difficulty,task_type,repo_area,starting_tier) \
        SELECT b.org_id,b.factory_project_id,b.work_item_id,$3,$4, \
        (SELECT COALESCE(e.detail->>'routeTier',e.detail->>'tier') FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text AND e.kind='run_start' AND e.run_id=b.metadata->>'pullRequestRunId' ORDER BY e.id DESC LIMIT 1), \
        (SELECT e.detail->>'tier' FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text AND e.kind='run_start' AND e.run_id=b.metadata->>'pullRequestRunId' ORDER BY e.id DESC LIMIT 1), \
        (SELECT count(*) FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text AND e.kind='run_start'), \
        (SELECT sum(e.cost_usd) FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text AND e.kind='run_end'), \
        (SELECT count(*) > 0 AND bool_and(e.cost_usd IS NOT NULL) FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text AND e.kind='run_end') AND NOT EXISTS (SELECT 1 FROM scarlett.event s WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.id::text AND s.kind='run_start' AND NOT EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=s.org_id AND e.factory_project_id=s.factory_project_id AND e.work_item_id=s.work_item_id AND e.run_id=s.run_id AND e.kind='run_end')), to_timestamp($5/1000.0), NULLIF(b.board,''), NULLIF(b.metadata->>'size',''), COALESCE(b.metadata->>'planType'='planned',false), b.metadata->>'difficulty', COALESCE(b.metadata->>'taskType',b.metadata->>'flowItem'), NULLIF(b.metadata->>'repoArea',''), \
         (SELECT e.detail->>'routeTier' FROM scarlett.event e JOIN scarlett.event publication_start \
             ON publication_start.org_id=e.org_id AND publication_start.factory_project_id=e.factory_project_id \
             AND publication_start.work_item_id=e.work_item_id AND publication_start.role=e.role \
             AND publication_start.kind='run_start' AND publication_start.run_id=b.metadata->>'pullRequestRunId' \
          WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text \
             AND e.kind='run_start' ORDER BY e.at,e.id LIMIT 1) \
        FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND (b.id=$6 OR ($6::uuid IS NULL AND EXISTS (SELECT 1 FROM factory_work_item_sources s JOIN scarlett_api_run_pull_requests p ON p.org_id=s.org_id AND p.project_id=s.factory_project_id AND p.run_id=$3 AND p.state='link' AND lower(s.url)=lower(p.html_url) WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id AND s.provider='github' AND s.source_type='pull-request' AND s.metadata->'factoryAuthored'='true'::jsonb))) \
        ON CONFLICT (org_id,factory_project_id,work_item_id,run_id) DO NOTHING")
        .bind(org).bind(project).bind(run).bind(sha).bind(landed_at_ms).bind(card).execute(&mut **tx).await?;
    Ok(())
}
