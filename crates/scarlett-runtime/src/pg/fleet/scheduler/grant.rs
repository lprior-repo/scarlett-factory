use std::sync::Arc;
use std::time::Duration;

use sqlx::{PgConnection, PgPool};
use tokio::time::Instant;
use uuid::Uuid;

use super::super::{FleetError, ReservationFence, schema};
use super::partition;

const CAPACITY_WAIT: Duration = Duration::from_secs(600);
const CAPACITY_POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Execution {
    Idle,
    Provider,
    Approval,
    Compile,
    Test,
    Publication,
}

impl Execution {
    const fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Provider => "provider",
            Self::Approval => "approval",
            Self::Compile => "compile",
            Self::Test => "test",
            Self::Publication => "publication",
        }
    }
}

#[derive(Clone)]
pub struct Grant(Arc<Bound>);

struct Bound {
    pool: PgPool,
    org: String,
    project: String,
    id: Uuid,
    lease_owner: String,
}

#[derive(sqlx::FromRow)]
struct Held {
    work_item_id: String,
    repo_id: String,
    reservation_id: String,
    phase: String,
    parent_revision: Option<String>,
    builds: i32,
    gpu_slots: i32,
    memory_bytes: i64,
    local_gpu: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Need {
    builds: i32,
    gpu_slots: i32,
    memory_bytes: i64,
}

impl Held {
    fn need(&self, phase: Execution) -> Need {
        match phase {
            Execution::Compile | Execution::Test => {
                Need { builds: self.builds, gpu_slots: 0, memory_bytes: self.memory_bytes }
            }
            Execution::Provider if self.local_gpu => {
                Need { builds: 0, gpu_slots: self.gpu_slots, memory_bytes: self.memory_bytes }
            }
            _ => Need { builds: 0, gpu_slots: 0, memory_bytes: 0 },
        }
    }
}

const HELD: &str = "SELECT g.work_item_id,r.repo_id,g.reservation_id,g.phase,g.parent_revision,g.builds,g.gpu_slots,
    g.memory_bytes,r.model_tier='local_gpu' AS local_gpu
    FROM factory_scheduler_grants g
    JOIN scarlett_fleet_reservations r ON r.reservation_id=g.reservation_id AND r.generation=g.reservation_generation
      AND r.owner_id=g.reservation_owner AND r.work_id=g.work_item_id AND r.project_id=g.factory_project_id
      AND r.status IN ('reserved','running')
      AND r.lease_expires_at_ms > (extract(epoch FROM clock_timestamp())*1000)::bigint
    JOIN factory_pending_starts p ON p.id=g.pending_id AND p.org_id=g.org_id
      AND p.factory_project_id=g.factory_project_id AND p.claim_generation=g.claim_generation
      AND p.status='leased' AND p.lease_owner=$4 AND p.lease_expires_at > clock_timestamp()
    WHERE g.org_id=$1 AND g.factory_project_id=$2 AND g.grant_id=$3";

impl Grant {
    #[allow(clippy::too_many_arguments, reason = "each value is a separate fence on the attempt")]
    pub async fn bind(
        pool: &PgPool, org: &str, project: &str, fence: &ReservationFence, pending: &str,
        claim_generation: i64, lease_owner: &str, parent: Option<&str>, worker: &str,
    ) -> Result<Self, FleetError> {
        let pending = Uuid::parse_str(pending).map_err(|_| FleetError::InvalidRequest)?;
        let id = Uuid::new_v4();
        let mut tx = pool.begin().await?;
        let bound = sqlx::query("INSERT INTO factory_scheduler_grants AS g
            (org_id,factory_project_id,grant_id,work_item_id,worker_id,parent_revision,pending_id,claim_generation,
             phase,work_item_generation,reservation_id,reservation_generation,reservation_owner,
             builds,gpu_slots,memory_bytes,disk_bytes)
            SELECT p.org_id,p.factory_project_id,$3,r.work_id,$4,$5,p.id,p.claim_generation,'idle',
             GREATEST(COALESCE((SELECT b.revision FROM factory_board_items b WHERE b.org_id=p.org_id
               AND b.factory_project_id=p.factory_project_id AND b.id::text=r.work_id),1),1),
             r.reservation_id,r.generation,r.owner_id,r.resource_builds,r.resource_gpu_slots,
             r.resource_memory_bytes::bigint,r.resource_disk_bytes::bigint
            FROM factory_pending_starts p JOIN scarlett_fleet_reservations r ON r.project_id=p.factory_project_id
            WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.id=$6 AND p.claim_generation=$7
              AND p.lease_owner=$8 AND p.status='leased' AND p.lease_expires_at > clock_timestamp()
              AND r.reservation_id=$9 AND r.generation=$10 AND r.owner_id=$11 AND r.work_id=$12 AND r.repo_id=$13
              AND r.status IN ('reserved','running')
              AND r.lease_expires_at_ms > (extract(epoch FROM clock_timestamp())*1000)::bigint
            ON CONFLICT (org_id,factory_project_id,reservation_id,reservation_generation) DO UPDATE SET
              grant_id=excluded.grant_id,claim_generation=excluded.claim_generation,pending_id=excluded.pending_id,
              parent_revision=excluded.parent_revision,phase='idle',phase_at=clock_timestamp()
            WHERE excluded.claim_generation > g.claim_generation
              OR (excluded.claim_generation = g.claim_generation
                  AND (g.parent_revision IS NULL OR g.parent_revision = excluded.parent_revision))")
            .bind(org).bind(project).bind(id).bind(worker).bind(parent).bind(pending).bind(claim_generation)
            .bind(lease_owner).bind(&fence.reservation_id).bind(fence.generation).bind(&fence.owner_id)
            .bind(&fence.work_id).bind(&fence.repo_id).execute(&mut *tx).await?;
        if bound.rows_affected() != 1 {
            return Err(FleetError::StaleReservation);
        }
        sqlx::query("UPDATE factory_scheduler_decisions SET grant_id=$4
            WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
            .bind(org).bind(project).bind(&fence.work_id).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Self(Arc::new(Bound {
            pool: pool.clone(), org: org.to_owned(), project: project.to_owned(), id,
            lease_owner: lease_owner.to_owned(),
        })))
    }

    async fn held(&self, connection: &mut PgConnection) -> Result<Held, FleetError> {
        sqlx::query_as(HELD).bind(&self.0.org).bind(&self.0.project).bind(self.0.id).bind(&self.0.lease_owner)
            .fetch_optional(connection).await?.ok_or(FleetError::StaleReservation)
    }

    pub async fn enter(&self, phase: Execution) -> Result<(), FleetError> {
        let deadline = Instant::now() + CAPACITY_WAIT;
        while !self.try_enter(phase).await? {
            if Instant::now() >= deadline {
                return Err(FleetError::InvalidState);
            }
            tokio::time::sleep(CAPACITY_POLL).await;
        }
        Ok(())
    }

    async fn try_enter(&self, phase: Execution) -> Result<bool, FleetError> {
        let mut connection = self.0.pool.acquire().await?;
        if self.held(&mut connection).await?.phase == phase.name() {
            if phase != Execution::Idle { return Ok(true); }
            let released: bool = sqlx::query_scalar("SELECT r.resource_builds=0 AND r.resource_gpu_slots=0
                FROM factory_scheduler_grants g JOIN scarlett_fleet_reservations r ON r.reservation_id=g.reservation_id
                WHERE g.org_id=$1 AND g.factory_project_id=$2 AND g.grant_id=$3")
                .bind(&self.0.org).bind(&self.0.project).bind(self.0.id).fetch_one(&mut *connection).await?;
            if released { return Ok(true); }
        }
        drop(connection);
        let mut tx = self.0.pool.begin().await?;
        schema::lock_fleet_state(&mut tx, "public").await?;
        let held = self.held(&mut tx).await?;
        let need = held.need(phase);
        if need.builds > 0 || need.gpu_slots > 0 {
            let fits: bool = sqlx::query_scalar("SELECT s.budget_builds >= $2 + COALESCE(sum(r.resource_builds),0)
                AND s.budget_gpu_slots >= $3 + COALESCE(sum(r.resource_gpu_slots),0)
                AND s.budget_memory_bytes >= $4 + COALESCE(sum(r.resource_memory_bytes),0)
                FROM fleet_state s LEFT JOIN scarlett_fleet_reservations r ON r.reservation_id<>$1
                  AND (r.status='running' OR (r.status='reserved'
                    AND r.lease_expires_at_ms > (extract(epoch FROM clock_timestamp())*1000)::bigint))
                WHERE s.singleton_id GROUP BY s.budget_builds,s.budget_gpu_slots,s.budget_memory_bytes")
                .bind(&held.reservation_id).bind(need.builds).bind(need.gpu_slots).bind(need.memory_bytes)
                .fetch_one(&mut *tx).await?;
            if !fits { return Ok(false); }
        }
        sqlx::query("UPDATE scarlett_fleet_reservations SET resource_builds=$2,resource_gpu_slots=$3,resource_memory_bytes=$4
            WHERE reservation_id=$1")
            .bind(&held.reservation_id).bind(need.builds).bind(need.gpu_slots).bind(need.memory_bytes)
            .execute(&mut *tx).await?;
        self.move_to(&mut tx, phase).await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn move_to(&self, connection: &mut PgConnection, phase: Execution) -> Result<(), FleetError> {
        sqlx::query("WITH before AS (SELECT * FROM factory_scheduler_grants
              WHERE org_id=$1 AND factory_project_id=$2 AND grant_id=$3),
            measured AS (INSERT INTO factory_scheduler_measurements
              (org_id,factory_project_id,measurement_id,worker_id,transition,workload,memory_capacity_bytes,
               storage_capacity_bytes,elapsed_ms,assumptions)
              SELECT org_id,factory_project_id,gen_random_uuid(),worker_id,phase,'agent turn',memory_bytes,disk_bytes,
               GREATEST((extract(epoch FROM clock_timestamp()-phase_at)*1000)::bigint,0),
               jsonb_build_object('builds',builds,'gpuSlots',gpu_slots)
              FROM before WHERE phase<>'idle' AND phase<>$4)
            UPDATE factory_scheduler_grants g SET phase=$4,
              phase_at=CASE WHEN g.phase=$4 THEN g.phase_at ELSE clock_timestamp() END
            WHERE g.org_id=$1 AND g.factory_project_id=$2 AND g.grant_id=$3")
            .bind(&self.0.org).bind(&self.0.project).bind(self.0.id).bind(phase.name()).execute(connection).await?;
        Ok(())
    }

    pub async fn lock_publication(&self, connection: &mut PgConnection, parent: &str) -> Result<(), FleetError> {
        let held = self.held(connection).await?;
        if held.parent_revision.as_deref() != Some(parent) {
            return Err(FleetError::StaleReservation);
        }
        let locked: Option<bool> = sqlx::query_scalar("SELECT true FROM scarlett_fleet_reservations
            WHERE reservation_id=$1 AND status IN ('reserved','running') FOR SHARE")
            .bind(&held.reservation_id).fetch_optional(&mut *connection).await?;
        if locked != Some(true) {
            return Err(FleetError::StaleReservation);
        }
        self.held(connection).await?;
        self.move_to(connection, Execution::Publication).await
    }

    pub async fn claim_paths(&self, paths: &[String]) -> Result<(), FleetError> {
        let mut tx = self.0.pool.begin().await?;
        let held = self.held(&mut tx).await?;
        partition::claim(&mut tx, &self.0.org, &self.0.project, &held.repo_id, &held.work_item_id, paths).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(local_gpu: bool) -> Held {
        Held { work_item_id: "card".into(), repo_id: "repo".into(), reservation_id: "r".into(), phase: "idle".into(),
            parent_revision: None, builds: 1, gpu_slots: 1, memory_bytes: 64, local_gpu }
    }

    #[test]
    fn waiting_on_a_hosted_model_or_an_approval_holds_no_scarce_capacity() {
        let none = Need { builds: 0, gpu_slots: 0, memory_bytes: 0 };
        assert_eq!(held(false).need(Execution::Provider), none);
        assert_eq!(held(true).need(Execution::Approval), none);
        assert_eq!(held(true).need(Execution::Idle), none);
    }

    #[test]
    fn local_models_hold_the_gpu_and_builds_hold_the_compiler() {
        assert_eq!(held(true).need(Execution::Provider), Need { builds: 0, gpu_slots: 1, memory_bytes: 64 });
        assert_eq!(held(true).need(Execution::Compile), Need { builds: 1, gpu_slots: 0, memory_bytes: 64 });
    }
}
