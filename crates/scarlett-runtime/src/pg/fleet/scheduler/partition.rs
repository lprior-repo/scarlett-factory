use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::super::{FleetError, ReserveRequest};
use super::Placement;
use crate::fleet_config::FleetLaneConfig;

const MAX_PATHS: usize = 4096;

pub(super) async fn propose(pool: &PgPool, org: &str, lane: &FleetLaneConfig) -> Result<(), FleetError> {
    sqlx::query("DELETE FROM factory_scheduler_measurements
        WHERE org_id=$1 AND factory_project_id=$2 AND recorded_at < clock_timestamp()-interval '30 days'")
        .bind(org).bind(lane.project_id()).execute(pool).await?;
    sqlx::query("WITH open_cards AS (
          SELECT b.id::text AS card,b.work_item_id FROM factory_board_items b
          WHERE b.org_id=$1 AND b.factory_project_id=$2 AND NOT EXISTS (SELECT 1 FROM factory_work_item_landings l
            WHERE l.org_id=b.org_id AND l.factory_project_id=b.factory_project_id AND l.work_item_id IN (b.id::text,b.work_item_id))
          ORDER BY b.updated_at DESC LIMIT 512),
        scopes AS (
          SELECT o.card,
            ARRAY(SELECT DISTINCT e FROM jsonb_array_elements_text(c.plan->'editablePaths') e ORDER BY e) AS paths,
            ARRAY(SELECT DISTINCT e FROM jsonb_array_elements_text(c.plan->'effects') e ORDER BY e) AS effects,
            ARRAY(SELECT d.card_id FROM factory_roadmap_items r CROSS JOIN LATERAL jsonb_array_elements_text(r.dependencies) x(id)
              JOIN factory_roadmap_items d ON d.org_id=r.org_id AND d.factory_project_id=r.factory_project_id AND d.id::text=x.id
              WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.card_id=o.card ORDER BY d.card_id) AS depends
          FROM open_cards o LEFT JOIN LATERAL (SELECT s.draft->'verification' AS plan FROM factory_contract_submissions s
            WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.work_item_id=o.work_item_id AND s.decision='approved'
              AND jsonb_typeof(s.draft->'verification'->'editablePaths')='array'
              AND jsonb_typeof(s.draft->'verification'->'effects')='array'
            ORDER BY s.version DESC LIMIT 1) c ON true),
        known AS (SELECT * FROM scopes s WHERE cardinality(paths)>0 OR cardinality(depends)>0
          OR EXISTS (SELECT 1 FROM scopes d WHERE s.card=ANY(d.depends))),
        linked AS (SELECT k.*,
            (SELECT count(*) FROM known o WHERE o.card<>k.card AND o.paths && k.paths) AS overlaps,
            (SELECT count(*) FROM known o WHERE k.card=ANY(o.depends)) AS dependents,
            (SELECT min(o.card) FROM known o WHERE o.card=k.card OR o.paths && k.paths OR o.card=ANY(k.depends) OR k.card=ANY(o.depends)) AS owner
          FROM known k)
        INSERT INTO factory_scheduler_partitions AS p
          (org_id,factory_project_id,work_item_id,owner_id,depends_on,editable_paths,effects,repo_id,
           conflict_weight,invalidation_weight,critical_path_weight,handoff_cost)
        SELECT $1,$2,l.card,l.owner,l.depends,l.paths,l.effects,$3,l.overlaps,cardinality(l.paths)*l.dependents,l.dependents,
          (SELECT count(*) FROM linked d WHERE d.card=ANY(l.depends) AND d.owner<>l.owner)
        FROM linked l
        ON CONFLICT (org_id,factory_project_id,work_item_id) DO UPDATE SET owner_id=excluded.owner_id,
          depends_on=excluded.depends_on,effects=excluded.effects,repo_id=excluded.repo_id,
          editable_paths=CASE WHEN EXISTS (SELECT 1 FROM scarlett_fleet_reservations r WHERE r.project_id=p.factory_project_id
              AND r.work_id=p.work_item_id AND r.status IN ('reserved','running'))
            THEN p.editable_paths ELSE excluded.editable_paths END,
          conflict_weight=excluded.conflict_weight,invalidation_weight=excluded.invalidation_weight,
          critical_path_weight=excluded.critical_path_weight,handoff_cost=excluded.handoff_cost,updated_at=clock_timestamp()")
        .bind(org).bind(lane.project_id()).bind(lane.repo_id()).execute(pool).await?;
    Ok(())
}

pub(super) async fn place(
    tx: &mut Transaction<'_, Postgres>, placement: Placement<'_>, request: &ReserveRequest<'_>,
) -> Result<Option<String>, FleetError> {
    lock(tx, placement.org, request.repo_id).await?;
    let paths: Option<Vec<String>> = sqlx::query_scalar("SELECT editable_paths FROM factory_scheduler_partitions
        WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
        .bind(placement.org).bind(request.project_id).bind(request.work_id).fetch_optional(&mut **tx).await?;
    let Some(paths) = paths.filter(|paths| !paths.is_empty()) else { return Ok(None) };
    if let Some((card, path)) = active_overlap(tx, placement.org, request.repo_id, request.project_id, request.work_id, &paths).await? {
        sqlx::query("UPDATE factory_scheduler_partitions SET conflicts=conflicts+CASE WHEN blocked_since IS NULL THEN 1 ELSE 0 END,
            blocked_since=COALESCE(blocked_since,clock_timestamp())
            WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
            .bind(placement.org).bind(request.project_id).bind(request.work_id).execute(&mut **tx).await?;
        return Ok(Some(reason("Shares files with active work", &card, &path)));
    }
    let ahead: Option<String> = sqlx::query_scalar("WITH me AS (
          SELECT p.critical_path_weight AS weight,p.blocked_since AS since,p.work_item_id AS card FROM factory_scheduler_partitions p
          WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.work_item_id=$3)
        SELECT q.work_item_id FROM me, factory_scheduler_partitions q
        JOIN factory_scheduler_decisions d ON d.org_id=q.org_id AND d.factory_project_id=q.factory_project_id
          AND d.work_item_id=q.work_item_id AND NOT d.feasible AND d.created_at > clock_timestamp()-interval '5 minutes'
        WHERE q.org_id=$1 AND q.repo_id=$4 AND q.blocked_since IS NOT NULL AND q.editable_paths && $5
          AND (q.factory_project_id<>$2 OR q.work_item_id<>$3)
          AND (CASE WHEN q.blocked_since < clock_timestamp()-interval '15 minutes' THEN 0 ELSE 1 END,
               CASE WHEN q.blocked_since < clock_timestamp()-interval '15 minutes' THEN 0 ELSE -q.critical_path_weight END,
               q.blocked_since,q.work_item_id)
            < (CASE WHEN me.since < clock_timestamp()-interval '15 minutes' THEN 0 ELSE 1 END,
               CASE WHEN me.since < clock_timestamp()-interval '15 minutes' THEN 0 ELSE -me.weight END,
               COALESCE(me.since,clock_timestamp()),me.card)
        ORDER BY q.blocked_since,q.work_item_id LIMIT 1")
        .bind(placement.org).bind(request.project_id).bind(request.work_id).bind(request.repo_id).bind(&paths)
        .fetch_optional(&mut **tx).await?;
    if let Some(card) = ahead {
        sqlx::query("UPDATE factory_scheduler_partitions SET blocked_since=COALESCE(blocked_since,clock_timestamp())
            WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
            .bind(placement.org).bind(request.project_id).bind(request.work_id).execute(&mut **tx).await?;
        return Ok(Some(reason("Next in line for the same files", &card, "")));
    }
    sqlx::query("UPDATE factory_scheduler_partitions SET
        blocked_ms=blocked_ms+(extract(epoch FROM clock_timestamp()-blocked_since)*1000)::bigint,blocked_since=NULL
        WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND blocked_since IS NOT NULL")
        .bind(placement.org).bind(request.project_id).bind(request.work_id).execute(&mut **tx).await?;
    Ok(None)
}

pub(super) async fn claim(
    tx: &mut PgConnection, org: &str, project: &str, repo: &str, card: &str, paths: &[String],
) -> Result<(), FleetError> {
    if paths.is_empty() { return Ok(()); }
    if paths.len() > MAX_PATHS { return Err(FleetError::InvalidRequest); }
    lock(tx, org, repo).await?;
    if active_overlap(tx, org, repo, project, card, paths).await?.is_some() {
        return Err(FleetError::InvalidState);
    }
    sqlx::query("INSERT INTO factory_scheduler_partitions AS p
        (org_id,factory_project_id,work_item_id,owner_id,depends_on,editable_paths,effects,repo_id,
         conflict_weight,invalidation_weight,critical_path_weight,handoff_cost)
        VALUES ($1,$2,$3,$3,'{}',$4,'{}',$5,0,0,0,0)
        ON CONFLICT (org_id,factory_project_id,work_item_id) DO UPDATE SET
        editable_paths=ARRAY(SELECT DISTINCT e FROM unnest(p.editable_paths || excluded.editable_paths) e ORDER BY e),
        updated_at=clock_timestamp()")
        .bind(org).bind(project).bind(card).bind(paths).bind(repo).execute(tx).await?;
    Ok(())
}

async fn lock(connection: &mut PgConnection, org: &str, repo: &str) -> Result<(), FleetError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(jsonb_build_array('partition',$1::text,$2::text)::text,0))")
        .bind(org).bind(repo).execute(connection).await?;
    Ok(())
}

async fn active_overlap(
    connection: &mut PgConnection, org: &str, repo: &str, project: &str, card: &str, paths: &[String],
) -> Result<Option<(String, String)>, FleetError> {
    Ok(sqlx::query_as("SELECT p.work_item_id,(SELECT min(e) FROM unnest(p.editable_paths) e WHERE e=ANY($5))
        FROM factory_scheduler_partitions p JOIN scarlett_fleet_reservations r ON r.project_id=p.factory_project_id
          AND r.work_id=p.work_item_id AND (r.status='running' OR (r.status='reserved'
            AND r.lease_expires_at_ms > (extract(epoch FROM clock_timestamp())*1000)::bigint))
        WHERE p.org_id=$1 AND p.repo_id=$2 AND (p.factory_project_id<>$3 OR p.work_item_id<>$4) AND p.editable_paths && $5
        ORDER BY p.work_item_id LIMIT 1")
        .bind(org).bind(repo).bind(project).bind(card).bind(paths).fetch_optional(connection).await?)
}

fn reason(lead: &str, card: &str, path: &str) -> String {
    let full = if path.is_empty() { format!("{lead}: {card}") } else { format!("{lead} {card}: {path}") };
    full.chars().take(512).collect()
}
