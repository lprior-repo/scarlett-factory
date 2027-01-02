use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) enum Kind { Gate, Merge, Outcome }

impl Kind {
    pub(crate) fn key(self) -> &'static str {
        match self { Self::Gate => "gate", Self::Merge => "merge", Self::Outcome => "outcome" }
    }
}

pub(crate) async fn lock(tx: &mut PgConnection, org: &str, project: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1),hashtext($2))")
        .bind(org).bind(project).execute(tx).await?;
    Ok(())
}

pub(crate) async fn load(tx: &mut PgConnection, org: &str, project: &str, lane: &str, station: &str) -> sqlx::Result<(i64,i64)> {
    sqlx::query_as("SELECT (SELECT count(*) FROM factory_station_occupancy s
        JOIN factory_open_runs r ON r.kickoff_id=s.kickoff_id AND r.org_id=s.org_id AND r.factory_project_id=s.factory_project_id
        WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.lane=$3 AND s.station=$4
        AND r.ended_at IS NULL AND r.closed_at IS NULL) +
        (SELECT count(*) FROM factory_station_external_leases s WHERE s.org_id=$1 AND s.factory_project_id=$2
        AND s.lane=$3 AND s.station=$4 AND s.expires_at>clock_timestamp()),
        COALESCE((SELECT capacity::bigint FROM factory_station_limits WHERE org_id=$1 AND factory_project_id=$2
        AND lane=$3 AND station=$4),1)")
        .bind(org).bind(project).bind(lane).bind(station).fetch_one(tx).await
}

pub(crate) async fn claim(tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, lane: &str, kind: Kind, id: Uuid) -> sqlx::Result<Option<Uuid>> {
    let station = kind.key();
    let (active, capacity) = load(tx,org,project,lane,station).await?;
    if active >= capacity { return Ok(None); }
    sqlx::query_scalar("INSERT INTO factory_station_external_leases
        (org_id,factory_project_id,lane,station,work_id,expires_at)
        VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '1 hour')
        ON CONFLICT (org_id,factory_project_id,station,work_id) DO UPDATE SET lane=excluded.lane,
          token=excluded.token,expires_at=excluded.expires_at WHERE factory_station_external_leases.expires_at<=clock_timestamp()
        RETURNING token")
        .bind(org).bind(project).bind(lane).bind(station).bind(id).fetch_optional(&mut **tx).await
}

pub async fn claim_patch_gate(pool: &PgPool, org: &str, project: &str, card: &str, kickoff: &str) -> sqlx::Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, org, project).await?;
    let (id,lane,area): (Uuid,String,Option<String>) = sqlx::query_as("SELECT b.id,COALESCE(b.board,'work'),b.metadata->>'repoArea' FROM factory_board_items b
        JOIN factory_open_runs r ON r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id AND r.work_item_id=b.id::text
        WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 AND r.kickoff_id=$4
          AND r.ended_at IS NULL AND r.closed_at IS NULL")
        .bind(org).bind(project).bind(card).bind(kickoff).fetch_one(&mut *tx).await?;
    if super::station_flow::red_main(&mut tx, org, project, area.as_deref()).await? { return Ok(None); }
    let token = claim(&mut tx,org,project,&lane,Kind::Gate,id).await?;
    tx.commit().await?;
    Ok(token)
}

pub async fn claim_board_merge(pool: &PgPool, org: &str, project: &str, lane: &str, area: Option<&str>, card: Uuid) -> sqlx::Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, org, project).await?;
    if super::station_flow::red_main(&mut tx, org, project, area).await? { return Ok(None); }
    let token = claim(&mut tx, org, project, lane, Kind::Merge, card).await?;
    tx.commit().await?;
    Ok(token)
}

pub async fn finish_patch_gate(pool: &PgPool, org: &str, project: &str, token: Uuid, started: chrono::DateTime<chrono::Utc>, passed: bool) -> sqlx::Result<()> {
    sqlx::query_scalar::<_, Uuid>("WITH finished AS (
        DELETE FROM factory_station_external_leases WHERE org_id=$1 AND factory_project_id=$2
        AND token=$3 AND station='gate' RETURNING work_id,token
    ) INSERT INTO factory_delivery_gates(org_id,factory_project_id,card_id,token,started_at,finished_at,passed)
      SELECT $1,$2,work_id,token,$4,greatest(clock_timestamp(),$4),$5 FROM finished RETURNING token")
        .bind(org).bind(project).bind(token).bind(started).bind(passed).fetch_one(pool).await?;
    Ok(())
}

pub async fn release(pool: &PgPool, token: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM factory_station_external_leases WHERE token=$1")
        .bind(token).execute(pool).await?;
    Ok(())
}
