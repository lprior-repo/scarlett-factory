use sqlx::{Postgres, Transaction};

pub struct LaneAdmission<'a> {
    pub org_id: &'a str,
    pub tier: &'a str,
}

pub(super) async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    item: &str,
    tier: &str,
    reservation: &str,
) -> Result<bool, sqlx::Error> {
    let dimensions: Option<(Option<String>, Option<String>)> = sqlx::query_as("SELECT NULLIF(board,''), NULLIF(metadata->>'size','') FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND (id::text=$3 OR work_item_id=$3) AND metadata->>'planType'='planned' ORDER BY id LIMIT 1")
        .bind(org).bind(project).bind(item).fetch_optional(&mut **tx).await?;
    let Some((lane, size)) = dimensions else { return Ok(true) };
    let reason = if lane.is_none() { Some("missing_lane") } else if size.is_none() { Some("missing_size") } else if size.as_deref().and_then(scarlett_core::capacity::size_weight).is_none() { Some("unknown_size") } else { None };
    if let Some(reason) = reason {
        hold(tx, org, project, item, lane.as_deref().unwrap_or(""), tier, "items", 1, 0, reason).await?;
        return Ok(false);
    }
    let lane = lane.unwrap_or_default();
    let size = size.unwrap_or_default();
    let weight = scarlett_core::capacity::size_weight(&size).unwrap_or_default();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("lane-admission:{org}:{project}:{lane}:{tier}"))
        .execute(&mut **tx).await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_lane_admissions WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND month_start=date_trunc('month',now() AT TIME ZONE 'UTC')::date)")
        .bind(org).bind(project).bind(item).fetch_one(&mut **tx).await?;
    if exists { return Ok(true) }
    let (from, to): (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) = sqlx::query_as("SELECT date_trunc('month',now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 month', date_trunc('month',now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'").fetch_one(&mut **tx).await?;
    let observed = crate::run_api::landing_capacity::observed(tx, org, project, &lane, tier, from, to).await?;
    let base = observed.unwrap_or(scarlett_core::contracts::factory_dispatch_policy::PROBATION_LANE_ALLOWANCE);
    let needed = if observed.is_some() { weight } else { 1 };
    let unit_kind = if observed.is_some() { "size_units" } else { "items" };
    if observed.is_some() {
        sqlx::query("INSERT INTO factory_lane_capacity_grant_expirations (grant_id,reason) SELECT id,'probation_completed' FROM factory_lane_capacity_grants WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND tier=$4 AND unit_kind='items' AND month_start=date_trunc('month',now() AT TIME ZONE 'UTC')::date ON CONFLICT DO NOTHING")
            .bind(org).bind(project).bind(&lane).bind(tier).execute(&mut **tx).await?;
    }
    let granted: i64 = sqlx::query_scalar("SELECT COALESCE(sum(units),0)::bigint FROM factory_lane_capacity_grants WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND tier=$4 AND unit_kind=$5 AND month_start=date_trunc('month',now() AT TIME ZONE 'UTC')::date")
        .bind(org).bind(project).bind(&lane).bind(tier).bind(unit_kind).fetch_one(&mut **tx).await?;
    let capacity = base.saturating_add(granted);
    let admitted: i64 = sqlx::query_scalar("SELECT CASE WHEN $5 THEN COALESCE(sum(units),0)::bigint ELSE count(*) END FROM factory_lane_admissions WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND tier=$4 AND month_start=date_trunc('month',now() AT TIME ZONE 'UTC')::date")
        .bind(org).bind(project).bind(&lane).bind(tier).bind(observed.is_some()).fetch_one(&mut **tx).await?;
    if admitted.saturating_add(needed) > capacity {
        hold(tx, org, project, item, &lane, tier, unit_kind, needed, capacity.saturating_sub(admitted).max(0), "capacity").await?;
        return Ok(false);
    }
    sqlx::query("INSERT INTO factory_lane_admissions (org_id,factory_project_id,work_item_id,month_start,lane,tier,size,reservation_id,units) VALUES ($1,$2,$3,date_trunc('month',now() AT TIME ZONE 'UTC')::date,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING")
        .bind(org).bind(project).bind(item).bind(lane).bind(tier).bind(size).bind(reservation).bind(weight).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM factory_lane_capacity_holds WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
        .bind(org).bind(project).bind(item).execute(&mut **tx).await?;
    Ok(true)
}

async fn hold(tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, item: &str, lane: &str, tier: &str, unit_kind: &str, needed: i64, free: i64, reason: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO factory_lane_capacity_holds (org_id,factory_project_id,work_item_id,month_start,lane,tier,unit_kind,units_needed,units_free,reason) VALUES ($1,$2,$3,date_trunc('month',now() AT TIME ZONE 'UTC')::date,$4,$5,$6,$7,$8,$9) ON CONFLICT (org_id,factory_project_id,work_item_id,month_start) DO UPDATE SET lane=EXCLUDED.lane,tier=EXCLUDED.tier,unit_kind=EXCLUDED.unit_kind,units_needed=EXCLUDED.units_needed,units_free=EXCLUDED.units_free,reason=EXCLUDED.reason,updated_at=now()")
        .bind(org).bind(project).bind(item).bind(lane).bind(tier).bind(unit_kind).bind(needed).bind(free).bind(reason).execute(&mut **tx).await?;
    Ok(())
}
