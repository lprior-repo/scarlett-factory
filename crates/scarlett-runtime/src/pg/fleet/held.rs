use sqlx::PgPool;

use super::ledger::{
    db_now, get_reservation_tx, release_in_tx, reservation_from_row, validate_opaque, validate_text,
};
use super::schema::{self, lock_fleet_state};
use super::{FleetError, FleetReceipt, FleetReservation, ReservationState, TerminalOutcome};

const MAX_LIST: u16 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldTurnRelease {
    Released(FleetReceipt),
    LeaseLive { lease_expires_at_ms: i64 },
    NotHeld,
}

pub async fn held_turns(
    pool: &PgPool,
    schema_name: &str,
    limit: u16,
) -> Result<Vec<FleetReservation>, FleetError> {
    if limit == 0 || limit > MAX_LIST {
        return Err(FleetError::InvalidRequest);
    }
    let reservations = schema::reservations_table(schema_name)?;
    sqlx::query(&format!("SELECT reservation_id,generation,work_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,reserved_slots,status,lease_expires_at_ms,worker_id FROM {reservations} WHERE status='running' AND lease_expires_at_ms<={} ORDER BY lease_expires_at_ms,reservation_id LIMIT $1", schema::NOW_MS))
        .bind(i64::from(limit))
        .fetch_all(pool)
        .await?
        .iter()
        .map(reservation_from_row)
        .collect()
}

pub async fn release_held_turn(
    pool: &PgPool,
    schema_name: &str,
    reservation_id: &str,
    generation: i64,
    actor: &str,
    reason: &str,
) -> Result<HeldTurnRelease, FleetError> {
    validate_opaque(reservation_id)?;
    validate_text(actor, 256)?;
    validate_text(reason, 1024)?;
    let reservations = schema::reservations_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let now = db_now(&mut tx).await?;
    let Some(held) = get_reservation_tx(&mut tx, &reservations, reservation_id)
        .await?
        .filter(|held| {
            held.fence.generation == generation && held.state == ReservationState::Running
        })
    else {
        return Ok(HeldTurnRelease::NotHeld);
    };
    if held.lease_expires_at_ms > now {
        return Ok(HeldTurnRelease::LeaseLive {
            lease_expires_at_ms: held.lease_expires_at_ms,
        });
    }
    let Some(receipt) = release_in_tx(
        &mut tx,
        schema_name,
        &held.fence,
        TerminalOutcome::Cancelled,
    )
    .await?
    else {
        return Ok(HeldTurnRelease::NotHeld);
    };
    sqlx::query(&format!("UPDATE {reservations} SET released_by=$3,release_reason=$4 WHERE reservation_id=$1 AND generation=$2"))
        .bind(reservation_id)
        .bind(generation)
        .bind(actor)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(HeldTurnRelease::Released(receipt))
}
