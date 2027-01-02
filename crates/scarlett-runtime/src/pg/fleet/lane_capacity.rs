use chrono::{DateTime, NaiveDate, Utc};
use sqlx::PgPool;

#[derive(Debug, sqlx::FromRow)]
pub struct CapacityHold {
    pub work_item_id: String,
    pub month_start: NaiveDate,
    pub lane: String,
    pub tier: String,
    pub unit_kind: String,
    pub units_needed: i64,
    pub units_free: i64,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub async fn read_holds(pool: &PgPool, org: &str, project: &str) -> Result<Vec<CapacityHold>, sqlx::Error> {
    sqlx::query_as("SELECT work_item_id,month_start,lane,tier,unit_kind,units_needed,units_free,reason,created_at,updated_at FROM factory_lane_capacity_holds WHERE org_id=$1 AND factory_project_id=$2 AND month_start=date_trunc('month',now() AT TIME ZONE 'UTC')::date ORDER BY updated_at DESC,work_item_id LIMIT 1000")
        .bind(org).bind(project).fetch_all(pool).await
}

pub async fn grant_capacity(pool: &PgPool, org: &str, project: &str, lane: &str, tier: &str, month_start: NaiveDate, unit_kind: &str, units: i64, actor: &str, reason: &str, idempotency_key: &str) -> Result<uuid::Uuid, sqlx::Error> {
    if !matches!(unit_kind, "items" | "size_units") || !(1..=10_000).contains(&units) || lane.trim().is_empty() || tier.trim().is_empty() || actor.trim().is_empty() || reason.trim().is_empty() || idempotency_key.trim().is_empty() {
        return Err(sqlx::Error::Protocol("invalid capacity grant".into()));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))").bind(format!("lane-admission:{org}:{project}:{lane}:{tier}")).execute(&mut *tx).await?;
    let (from, to): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as("SELECT date_trunc('month',now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 month',date_trunc('month',now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'").fetch_one(&mut *tx).await?;
    let observed = crate::run_api::landing_capacity::observed(&mut tx, org, project, lane, tier, from, to).await?;
    if (observed.is_some() && unit_kind != "size_units") || (observed.is_none() && unit_kind != "items") {
        return Err(sqlx::Error::Protocol("capacity mode changed; refresh the hold".into()));
    }
    let id = sqlx::query_scalar("INSERT INTO factory_lane_capacity_grants (org_id,factory_project_id,lane,tier,month_start,unit_kind,units,actor,reason,idempotency_key) SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10 WHERE $5=date_trunc('month',now() AT TIME ZONE 'UTC')::date ON CONFLICT (org_id,factory_project_id,idempotency_key) DO UPDATE SET idempotency_key=EXCLUDED.idempotency_key WHERE factory_lane_capacity_grants.lane=EXCLUDED.lane AND factory_lane_capacity_grants.tier=EXCLUDED.tier AND factory_lane_capacity_grants.month_start=EXCLUDED.month_start AND factory_lane_capacity_grants.unit_kind=EXCLUDED.unit_kind AND factory_lane_capacity_grants.units=EXCLUDED.units AND factory_lane_capacity_grants.actor=EXCLUDED.actor AND factory_lane_capacity_grants.reason=EXCLUDED.reason RETURNING id")
        .bind(org).bind(project).bind(lane).bind(tier).bind(month_start).bind(unit_kind).bind(units).bind(actor).bind(reason).bind(idempotency_key).fetch_optional(&mut *tx).await?
        .ok_or_else(|| sqlx::Error::Protocol("expired or conflicting capacity grant".into()))?;
    tx.commit().await?;
    Ok(id)
}
