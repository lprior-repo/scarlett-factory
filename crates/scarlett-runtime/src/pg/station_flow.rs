use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};

use super::factory_open_runs::FactoryOpenRun;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Refusal {
    #[error("Implementation needs a scope of at most 300 changed lines or one module; split the work in Planning")]
    SplitRequired,
    #[error("The work item's area is on hold after a failed main specification check")]
    RedMain,
    #[error("No station capacity is available")]
    StationFull,
    #[error("No implementation/review lane slot is available")]
    LaneFull,
    #[error("No downstream review capacity is available")]
    ReviewFull,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Station { Planning, Contract, Implementation, Gate, Review, Merge, Outcome, Other }

impl Station {
    fn from_phase(key: &str, skill: &str, role: &str) -> Self {
        match (key, skill, role) {
            ("planning", _, _) | (_, "factory-plan", _) => Self::Planning,
            ("contract", _, _) | (_, "factory-contract", _) => Self::Contract,
            ("gate", _, _) | (_, "factory-gate", _) => Self::Gate,
            ("merge", _, _) | (_, "factory-merge", _) => Self::Merge,
            ("outcome", _, _) | (_, "factory-outcome", _) => Self::Outcome,
            (_, _, "review") => Self::Review,
            ("execute", _, _) | (_, "factory-build", _) => Self::Implementation,
            _ => Self::Other,
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Planning => "planning", Self::Contract => "contract",
            Self::Implementation => "implementation", Self::Gate => "gate",
            Self::Review => "review", Self::Merge => "merge", Self::Outcome => "outcome",
            Self::Other => "other",
        }
    }

    const fn uses_lane_slot(self) -> bool {
        matches!(self, Self::Implementation | Self::Gate | Self::Review)
    }
}

pub(crate) fn size_admitted(metadata: &Value) -> bool {
    matches!(metadata["estimatedChangedLines"].as_u64(), Some(1..=300))
        || metadata["estimatedModules"].as_u64() == Some(1)
}

#[derive(sqlx::FromRow)]
struct Card {
    id: uuid::Uuid,
    lane: String,
    phase: String,
    skill: String,
    metadata: Value,
}

const CARD: &str = "SELECT c.id, COALESCE(c.board, 'work') AS lane, p.phase_key AS phase,
    COALESCE(p.runner->>'skill','') AS skill, COALESCE(c.metadata, '{}'::jsonb) AS metadata
    FROM factory_board_items c JOIN board_phases p ON p.org_id=c.org_id
    AND p.factory_project_id=c.factory_project_id AND p.board_key=COALESCE(c.board,'work')
    AND c.stages=jsonb_build_array(p.phase_key) AND p.kind='working'
    AND p.runner->>'context'=$4
    WHERE c.org_id=$1 AND c.factory_project_id=$2 AND c.id::text=$3";

pub(super) async fn reserve(
    tx: &mut Transaction<'_, Postgres>, run: &FactoryOpenRun,
) -> Result<Result<(), Refusal>, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))")
        .bind(&run.org_id).bind(&run.factory_project_id).execute(&mut **tx).await?;
    let Some(card) = sqlx::query_as::<_, Card>(CARD)
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&run.work_item_id).bind(&run.role)
        .fetch_optional(&mut **tx).await? else { return Ok(Ok(())); };
    let station = Station::from_phase(&card.phase, &card.skill, &run.role);
    if station == Station::Implementation && !size_admitted(&card.metadata) {
        return Ok(Err(Refusal::SplitRequired));
    }
    if red_main(tx, run, card.metadata["repoArea"].as_str()).await? {
        return Ok(Err(Refusal::RedMain));
    }
    prune(tx, run, &card.lane).await?;
    let already_active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_open_runs
        WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3
        AND ended_at IS NULL AND closed_at IS NULL)")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&run.work_item_id)
        .fetch_one(&mut **tx).await?;
    if already_active { return Ok(Err(Refusal::StationFull)); }
    let (active, capacity) = load(tx, run, &card, station).await?;
    if active >= capacity {
        return Ok(Err(Refusal::StationFull));
    }
    let slot = if station.uses_lane_slot() {
        match claim_slot(tx, run, &card, station).await? {
            Ok(slot) => Some(slot),
            Err(reason) => return Ok(Err(reason)),
        }
    } else { None };
    put(tx, run, &card, station, slot).await?;
    Ok(Ok(()))
}

async fn load(
    tx: &mut PgConnection, run: &FactoryOpenRun, card: &Card, station: Station,
) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT (SELECT count(*) FROM factory_station_occupancy s
        JOIN factory_open_runs r ON r.kickoff_id=s.kickoff_id
        WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.lane=$3 AND s.station=$4
        AND r.ended_at IS NULL AND r.closed_at IS NULL), COALESCE((SELECT capacity::bigint
        FROM factory_station_limits WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND station=$4),1)")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&card.lane).bind(station.key())
        .fetch_one(tx).await
}

const PRUNE: &str = "DELETE FROM factory_station_occupancy s
    WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.lane=$3
    AND NOT EXISTS (SELECT 1 FROM factory_open_runs r WHERE r.kickoff_id=s.kickoff_id
         AND r.ended_at IS NULL AND r.closed_at IS NULL)
    AND (s.slot IS NULL OR NOT EXISTS (SELECT 1 FROM factory_board_items c
         JOIN board_phases p ON p.org_id=c.org_id AND p.factory_project_id=c.factory_project_id
         AND p.board_key=COALESCE(c.board,'work') AND c.stages=jsonb_build_array(p.phase_key)
         WHERE c.org_id=s.org_id AND c.factory_project_id=s.factory_project_id AND c.id=s.card_id
         AND p.board_key=s.lane AND p.kind='working' AND (p.runner->>'context'='review'
              OR p.phase_key IN ('execute','gate') OR p.runner->>'skill' IN ('factory-build','factory-gate'))
         AND (s.station <> 'review' OR c.metadata->>'reviewVerdict' IS DISTINCT FROM 'approve'
              OR NULLIF(c.metadata->>'reviewedHeadSha','') IS NULL
              OR c.metadata->>'reviewedHeadSha' IS DISTINCT FROM c.metadata->>'pullRequestHeadSha')));";

async fn prune(tx: &mut PgConnection, run: &FactoryOpenRun, lane: &str) -> Result<(), sqlx::Error> {
    sqlx::query(PRUNE).bind(&run.org_id).bind(&run.factory_project_id).bind(lane).execute(tx).await?;
    Ok(())
}

async fn claim_slot(
    tx: &mut PgConnection, run: &FactoryOpenRun, card: &Card, station: Station,
) -> Result<Result<i16, Refusal>, sqlx::Error> {
    let owned = sqlx::query_scalar("SELECT slot FROM factory_station_occupancy
        WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND card_id=$4 AND slot IS NOT NULL")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&card.lane).bind(card.id)
        .fetch_optional(&mut *tx).await?;
    let review: i64 = sqlx::query_scalar("SELECT COALESCE((SELECT capacity::bigint FROM factory_station_limits
        WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND station='review'),1)")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&card.lane).fetch_one(&mut *tx).await?;
    if station == Station::Implementation && review_demand(tx, run, card).await? >= review {
        return Ok(Err(Refusal::ReviewFull));
    }
    if let Some(slot) = owned { return Ok(Ok(slot)); }
    let available = sqlx::query_scalar("SELECT number::smallint FROM generate_series(1::bigint, LEAST($4::bigint,COALESCE(
        (SELECT capacity::bigint FROM factory_station_limits WHERE org_id=$1 AND factory_project_id=$2
         AND lane=$3 AND station='implementation'),1))) number WHERE NOT EXISTS (
        SELECT 1 FROM factory_station_occupancy WHERE org_id=$1 AND factory_project_id=$2
          AND lane=$3 AND slot=number) ORDER BY number LIMIT 1")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&card.lane).bind(review)
        .fetch_optional(tx).await?;
    Ok(available.ok_or(Refusal::LaneFull))
}

async fn review_demand(tx: &mut PgConnection, run: &FactoryOpenRun, card: &Card) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM (
        SELECT card_id AS id FROM factory_station_occupancy WHERE org_id=$1 AND factory_project_id=$2
        AND lane=$3 AND slot IS NOT NULL
        UNION SELECT c.id FROM factory_board_items c JOIN board_phases p ON p.org_id=c.org_id
        AND p.factory_project_id=c.factory_project_id AND p.board_key=COALESCE(c.board,'work')
        AND c.stages=jsonb_build_array(p.phase_key) WHERE c.org_id=$1 AND c.factory_project_id=$2
        AND p.board_key=$3 AND p.kind='working' AND p.runner->>'context'='review'
        AND (c.metadata->>'reviewVerdict' IS DISTINCT FROM 'approve'
            OR NULLIF(c.metadata->>'reviewedHeadSha','') IS NULL
            OR c.metadata->>'reviewedHeadSha' IS DISTINCT FROM c.metadata->>'pullRequestHeadSha')
        ) demand WHERE id <> $4")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&card.lane).bind(card.id)
        .fetch_one(tx).await
}

async fn put(tx: &mut PgConnection, run: &FactoryOpenRun, card: &Card, station: Station, slot: Option<i16>) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO factory_station_occupancy
        (org_id,factory_project_id,lane,station,slot,card_id,kickoff_id) VALUES ($1,$2,$3,$4,$5,$6,$7)
        ON CONFLICT (org_id,factory_project_id,card_id) DO UPDATE SET lane=EXCLUDED.lane,
        station=EXCLUDED.station,slot=EXCLUDED.slot,kickoff_id=EXCLUDED.kickoff_id")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(&card.lane).bind(station.key())
        .bind(slot).bind(card.id).bind(&run.kickoff_id).execute(tx).await?;
    Ok(())
}

async fn red_main(tx: &mut PgConnection, run: &FactoryOpenRun, area: Option<&str>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM (
        SELECT DISTINCT ON (area) status, area FROM (
            SELECT c.status, c.created_at, c.id, NULLIF(b.metadata->>'repoArea','') AS area
            FROM scarlett_post_merge_checks c LEFT JOIN LATERAL (
                SELECT metadata FROM factory_board_items WHERE org_id=c.org_id AND factory_project_id=c.project_id
                AND work_item_id=c.work_item_id ORDER BY id LIMIT 1
            ) b ON true WHERE c.org_id=$1 AND c.project_id=$2 AND c.check_kind='specification'
              AND c.status IN ('passed','failed')
        ) observations WHERE area IS NULL OR NULLIF($3,'') IS NULL OR area=$3
        ORDER BY area, created_at DESC, id DESC
    ) latest WHERE status='failed')")
        .bind(&run.org_id).bind(&run.factory_project_id).bind(area).fetch_one(tx).await
}
