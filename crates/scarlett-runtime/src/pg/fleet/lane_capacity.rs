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

pub async fn read_hold(
    pool: &PgPool, org: &str, project: &str, item: &str,
) -> Result<Option<CapacityHold>, sqlx::Error> {
    sqlx::query_as("SELECT work_item_id,month_start,lane,tier,unit_kind,units_needed,units_free,reason,created_at,updated_at
        FROM factory_lane_capacity_holds WHERE org_id=$1 AND factory_project_id=$2
        AND work_item_id=$3 AND month_start=date_trunc('month',now() AT TIME ZONE 'UTC')::date")
        .bind(org).bind(project).bind(item).fetch_optional(pool).await
}
pub async fn grant_capacity(
    pool: &PgPool, org: &str, project: &str, lane: &str, tier: &str, month_start: NaiveDate,
    unit_kind: &str, units: i64, actor: &str, reason: &str, idempotency_key: &str,
) -> Result<uuid::Uuid, sqlx::Error> {
    if !matches!(unit_kind, "items" | "size_units") || !(1..=10_000).contains(&units)
        || [lane, tier, actor, reason, idempotency_key].iter().any(|value| value.trim().is_empty())
    {
        return Err(sqlx::Error::Protocol("invalid capacity grant".into()));
    }
    let mut tx = pool.begin().await?;
    let scope = super::lane_admission::Lane { org, project, name: lane, tier };
    let capacity = scope.capacity(&mut tx).await?;
    if month_start != capacity.month || unit_kind != capacity.unit_kind() {
        tx.commit().await?;
        return Err(sqlx::Error::Protocol("capacity period or mode changed; refresh the hold".into()));
    }
    let inserted = sqlx::query_scalar("INSERT INTO factory_lane_capacity_grants
        (org_id,factory_project_id,lane,tier,month_start,unit_kind,units,actor,reason,idempotency_key)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
        ON CONFLICT (org_id,factory_project_id,idempotency_key) DO NOTHING RETURNING id")
        .bind(org).bind(project).bind(lane).bind(tier).bind(month_start).bind(unit_kind)
        .bind(units).bind(actor).bind(reason).bind(idempotency_key).fetch_optional(&mut *tx).await?;
    let id = match inserted {
        Some(id) => id,
        None => sqlx::query_scalar("SELECT id FROM factory_lane_capacity_grants
            WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND tier=$4 AND month_start=$5
            AND unit_kind=$6 AND units=$7 AND actor=$8 AND reason=$9 AND idempotency_key=$10")
            .bind(org).bind(project).bind(lane).bind(tier).bind(month_start).bind(unit_kind)
            .bind(units).bind(actor).bind(reason).bind(idempotency_key).fetch_optional(&mut *tx).await?
            .ok_or_else(|| sqlx::Error::Protocol("conflicting capacity grant".into()))?,
    };
    tx.commit().await?;
    Ok(id)
}
