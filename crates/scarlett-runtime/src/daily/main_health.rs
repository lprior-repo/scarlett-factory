use chrono::{DateTime, Utc};
use scarlett_core::daily::MainHealth;
use sqlx::PgPool;

pub(super) async fn report(pool: &PgPool, org: &str, project: &str, cutoff: DateTime<Utc>) -> Result<Option<MainHealth>, sqlx::Error> {
    let (measured, red_since, paused_lanes) = sqlx::query_as::<_, (bool, Option<DateTime<Utc>>, Vec<String>)>(
        "WITH checks AS MATERIALIZED (
             SELECT c.status,c.created_at,c.updated_at,c.id,c.verified_repository,c.verified_branch,
                    NULLIF(card.metadata->>'repoArea','') AS area
             FROM public.scarlett_post_merge_checks c LEFT JOIN LATERAL (
                SELECT metadata FROM public.factory_board_items WHERE org_id=c.org_id
                AND factory_project_id=c.project_id AND work_item_id=c.work_item_id ORDER BY id LIMIT 1
             ) card ON true WHERE c.org_id=$1 AND c.project_id=$2 AND c.check_kind='specification'
              AND c.verified_repository IS NOT NULL AND c.verified_branch IS NOT NULL
              AND c.status IN ('passed','failed') AND c.updated_at < $3
         ), latest AS (
             SELECT DISTINCT ON (area,verified_repository,verified_branch) * FROM checks
             ORDER BY area,verified_repository,verified_branch,created_at DESC,id DESC
         ), red AS (
            SELECT failed.area, min(c.updated_at) AS since FROM latest failed JOIN checks c
             ON c.area IS NOT DISTINCT FROM failed.area AND c.status='failed'
               AND (c.verified_repository,c.verified_branch)=(failed.verified_repository,failed.verified_branch)
             WHERE failed.status='failed' AND NOT EXISTS (SELECT 1 FROM checks passed WHERE passed.status='passed'
                 AND passed.area IS NOT DISTINCT FROM c.area
                 AND (passed.verified_repository,passed.verified_branch)=(c.verified_repository,c.verified_branch)
                 AND (passed.created_at,passed.id) > (c.created_at,c.id))
            GROUP BY failed.area
         ) SELECT EXISTS (SELECT 1 FROM latest),(SELECT min(since) FROM red),ARRAY(
             SELECT DISTINCT coalesce(b.board,'work') FROM public.factory_board_items b
             WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.created_at < $3
              AND EXISTS (SELECT 1 FROM red r WHERE r.area IS NOT DISTINCT FROM NULLIF(b.metadata->>'repoArea',''))
              AND NOT EXISTS (SELECT 1 FROM public.factory_board_item_tombstones t WHERE t.org_id=b.org_id
               AND t.factory_project_id=b.factory_project_id AND t.id=b.id AND t.deleted_at < $3)
             ORDER BY 1 LIMIT 64)",
    ).bind(org).bind(project).bind(cutoff).fetch_one(pool).await?;
    Ok(measured.then_some(MainHealth { red_since, paused_lanes }))
}
