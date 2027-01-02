use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{Postgres, Transaction};

use scarlett_core::contracts::factory_dispatch_policy::PROBATION_LANE_ALLOWANCE;

#[derive(Clone, Copy)]
pub struct LaneAdmission<'a> {
    pub org_id: &'a str,
    pub tier: &'a str,
}

#[derive(Clone, Copy)]
pub(super) struct Lane<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub name: &'a str,
    pub tier: &'a str,
}

pub(super) struct Capacity {
    pub month: NaiveDate,
    pub observed: Option<i64>,
}

impl Capacity {
    pub fn unit_kind(&self) -> &'static str {
        if self.observed.is_some() { "size_units" } else { "items" }
    }
}

impl Lane<'_> {
    pub async fn capacity(self, tx: &mut Transaction<'_, Postgres>) -> Result<Capacity, sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(jsonb_build_array('lane-admission'::text,$1::text,$2::text,$3::text,$4::text)::text,0))")
            .bind(self.org).bind(self.project).bind(self.name).bind(self.tier).execute(&mut **tx).await?;
        let (month, from, to, as_of): (NaiveDate, DateTime<Utc>, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
            "WITH sampled AS (SELECT clock_timestamp() AS at),
             bounds AS (SELECT at,date_trunc('month',at AT TIME ZONE 'UTC') AS month FROM sampled)
             SELECT month::date,(month-interval '1 month') AT TIME ZONE 'UTC',month AT TIME ZONE 'UTC',at FROM bounds",
        ).fetch_one(&mut **tx).await?;
        let observed = crate::run_api::landing_capacity::observed_as_of(
            tx, self.org, self.project, self.name, self.tier, from, to, as_of,
        ).await?;
        if observed.is_some() {
            sqlx::query("INSERT INTO factory_lane_capacity_grant_expirations (grant_id,reason)
                SELECT id,'probation_completed' FROM factory_lane_capacity_grants
                WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND tier=$4
                AND unit_kind='items' AND month_start=$5 ON CONFLICT DO NOTHING")
                .bind(self.org).bind(self.project).bind(self.name).bind(self.tier).bind(month)
                .execute(&mut **tx).await?;
        }
        Ok(Capacity { month, observed })
    }

    async fn free(self, tx: &mut Transaction<'_, Postgres>, capacity: &Capacity) -> Result<i64, sqlx::Error> {
        let base = capacity.observed.map_or(PROBATION_LANE_ALLOWANCE, |observed| observed);
        sqlx::query_scalar("SELECT greatest($7::bigint + COALESCE((
            SELECT sum(g.units) FROM factory_lane_capacity_grants g
            WHERE g.org_id=$1 AND g.factory_project_id=$2 AND g.lane=$3 AND g.tier=$4
            AND g.month_start=$5 AND g.unit_kind=$6 AND NOT EXISTS (
                SELECT 1 FROM factory_lane_capacity_grant_expirations e WHERE e.grant_id=g.id
            )),0) - (SELECT CASE WHEN $6='items' THEN count(*) ELSE COALESCE(sum(units),0) END
            FROM factory_lane_admissions WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3
            AND tier=$4 AND month_start=$5),0)::bigint")
            .bind(self.org).bind(self.project).bind(self.name).bind(self.tier).bind(capacity.month)
            .bind(capacity.unit_kind()).bind(base).fetch_one(&mut **tx).await
    }
}

pub(super) async fn reserve(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    item: &str,
    tier: &str,
    reservation: &str,
    reservations: &str,
) -> Result<bool, sqlx::Error> {
    let card: Option<(String, String, Option<String>, bool)> = sqlx::query_as("SELECT id::text,
        COALESCE(NULLIF(btrim(board),''),''), NULLIF(btrim(metadata->>'size'),''),
        COALESCE(metadata->>'planType'='planned',false) FROM factory_board_items
        WHERE org_id=$1 AND factory_project_id=$2 AND (id::text=$3 OR work_item_id=$3)
        ORDER BY (id::text=$3) DESC,id LIMIT 1 FOR SHARE")
        .bind(org).bind(project).bind(item).fetch_optional(&mut **tx).await?;
    let Some((item, name, size, planned)) = card else { return Ok(true) };
    let lane = Lane { org, project, name: &name, tier };
    if !planned {
        clear_hold(tx, lane, &item).await?;
        return Ok(true);
    }
    let capacity = lane.capacity(tx).await?;
    reclaim_expired(tx, lane, capacity.month, reservations).await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_lane_admissions
        WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND month_start=$4)")
        .bind(org).bind(project).bind(&item).bind(capacity.month).fetch_one(&mut **tx).await?;
    if !exists && !admit(tx, lane, &item, size.as_deref(), reservation, &capacity).await? {
        return Ok(false);
    }
    clear_hold(tx, lane, &item).await?;
    Ok(true)
}

async fn reclaim_expired(
    tx: &mut Transaction<'_, Postgres>, lane: Lane<'_>, month: NaiveDate, reservations: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!("DELETE FROM factory_lane_admissions a USING {reservations} r
        WHERE a.org_id=$1 AND a.factory_project_id=$2 AND a.lane=$3 AND a.tier=$4
        AND a.month_start=$5 AND r.reservation_id=a.reservation_id AND r.project_id=a.factory_project_id
        AND (r.status='expired' OR (r.status='reserved' AND r.lease_expires_at_ms<={}))
        AND NOT EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=a.org_id
            AND e.factory_project_id=a.factory_project_id AND e.kind='run_start'
            AND (e.work_item_id=a.work_item_id OR e.work_item_id=r.work_id)
            AND e.at >= (a.month_start::timestamp AT TIME ZONE 'UTC'))", super::schema::NOW_MS))
        .bind(lane.org).bind(lane.project).bind(lane.name).bind(lane.tier).bind(month)
        .execute(&mut **tx).await?;
    Ok(())
}

async fn admit(
    tx: &mut Transaction<'_, Postgres>, lane: Lane<'_>, item: &str, size: Option<&str>,
    reservation: &str, capacity: &Capacity,
) -> Result<bool, sqlx::Error> {
    let sizing = size.and_then(|size| scarlett_core::capacity::size_weight(size).map(|weight| (size, weight)));
    let (size, weight) = match (lane.name, size, sizing) {
        ("", _, _) => return hold(tx, lane, item, capacity, 1, 0, "missing_lane").await,
        (_, None, _) => return hold(tx, lane, item, capacity, 1, 0, "missing_size").await,
        (_, _, None) => return hold(tx, lane, item, capacity, 1, 0, "unknown_size").await,
        (_, _, Some(sizing)) => sizing,
    };
    let needed = if capacity.observed.is_some() { weight } else { 1 };
    let free = lane.free(tx, capacity).await?;
    if needed > free {
        return hold(tx, lane, item, capacity, needed, free, "capacity").await;
    }
    sqlx::query("INSERT INTO factory_lane_admissions
        (org_id,factory_project_id,work_item_id,month_start,lane,tier,size,reservation_id,units)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING")
        .bind(lane.org).bind(lane.project).bind(item).bind(capacity.month).bind(lane.name)
        .bind(lane.tier).bind(size).bind(reservation).bind(weight).execute(&mut **tx).await?;
    Ok(true)
}

async fn hold(
    tx: &mut Transaction<'_, Postgres>, lane: Lane<'_>, item: &str, capacity: &Capacity,
    needed: i64, free: i64, reason: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query("INSERT INTO factory_lane_capacity_holds
        (org_id,factory_project_id,work_item_id,month_start,lane,tier,unit_kind,units_needed,units_free,reason)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
        ON CONFLICT (org_id,factory_project_id,work_item_id,month_start) DO UPDATE
        SET lane=EXCLUDED.lane,tier=EXCLUDED.tier,unit_kind=EXCLUDED.unit_kind,
        units_needed=EXCLUDED.units_needed,units_free=EXCLUDED.units_free,reason=EXCLUDED.reason,updated_at=now()")
        .bind(lane.org).bind(lane.project).bind(item).bind(capacity.month).bind(lane.name)
        .bind(lane.tier).bind(capacity.unit_kind()).bind(needed).bind(free).bind(reason)
        .execute(&mut **tx).await?;
    Ok(false)
}

async fn clear_hold(tx: &mut Transaction<'_, Postgres>, lane: Lane<'_>, item: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM factory_lane_capacity_holds WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3
        AND month_start=date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC')::date")
        .bind(lane.org).bind(lane.project).bind(item).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn release(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, fence: &super::ReservationFence,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM factory_lane_admissions a WHERE a.org_id=$1 AND a.factory_project_id=$2
        AND a.reservation_id=$3 AND NOT EXISTS (
            SELECT 1 FROM scarlett.event e WHERE e.org_id=a.org_id AND e.factory_project_id=a.factory_project_id
            AND (e.work_item_id=a.work_item_id OR e.work_item_id=$4)
            AND e.kind='run_start' AND e.at >= (a.month_start::timestamp AT TIME ZONE 'UTC')
        )")
        .bind(org).bind(project).bind(&fence.reservation_id).bind(&fence.work_id)
        .execute(&mut **tx).await?;
    Ok(())
}
