use std::{
    collections::HashSet,
    error::Error,
    io,
    panic::AssertUnwindSafe,
    time::{SystemTime, UNIX_EPOCH},
};

use futures::FutureExt;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{self, FleetReservation, ReserveOutcome};
use serde::Serialize;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use uuid::Uuid;

const OPT_IN: &str = "SCARLETT_TEST_DISPOSABLE_DB";
const DATABASE_URL: &str = "SCARLETT_PG_TEST_URL";
const ABANDONED_LEASE_MS: i64 = 1_000;
const RUNNING_LEASE_MS: i64 = 3_600_000;

#[derive(Serialize)]
pub struct TrialReceipt {
    mode: &'static str,
    capacity: u16,
    replicas: u8,
    admission_attempts: u64,
    accepted: u64,
    duplicate_owner_rejections: u64,
    cap_reached: bool,
    recovered_abandoned: u64,
    post_restart_active: u64,
    stale_writer_rejected: bool,
    replenishments: u64,
    running_auto: u64,
    running_sol_low: u64,
    ratio_target: u64,
    ratio_pressure_verified: bool,
    elapsed_ms: u64,
    admissions_per_second: f64,
}

struct Lab {
    pool: PgPool,
    url: String,
    schema: String,
}

impl Lab {
    async fn create() -> Result<Self, Box<dyn Error>> {
        if std::env::var(OPT_IN).as_deref() != Ok("yes") {
            return Err(io::Error::other(format!("{OPT_IN}=yes is required")).into());
        }
        let url = std::env::var(DATABASE_URL).map_err(|_| {
            io::Error::other(format!(
                "{DATABASE_URL} must name a disposable loopback PostgreSQL database"
            ))
        })?;
        let options = url.parse::<PgConnectOptions>()?;
        if !matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1") {
            return Err(
                io::Error::other("fleet trial requires a loopback PostgreSQL database").into(),
            );
        }
        let schema = format!("d_frt_{}_{}", std::process::id(), Uuid::new_v4().simple());
        let admin = PgPool::connect(&url).await?;
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await?;
        admin.close().await;
        let search_path = schema.clone();
        let pool = match PgPoolOptions::new()
            .max_connections(8)
            .after_connect(move |conn, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {search_path}"))
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            })
            .connect(&url)
            .await
        {
            Ok(pool) => pool,
            Err(error) => {
                let admin = PgPool::connect(&url).await?;
                let cleanup = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
                    .execute(&admin)
                    .await;
                admin.close().await;
                cleanup?;
                return Err(error.into());
            }
        };
        Ok(Self { pool, url, schema })
    }

    async fn reopen(&self) -> Result<PgPool, sqlx::Error> {
        let search_path = self.schema.clone();
        PgPoolOptions::new()
            .max_connections(8)
            .after_connect(move |conn, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {search_path}"))
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            })
            .connect(&self.url)
            .await
    }

    async fn cleanup(self) -> Result<(), Box<dyn Error>> {
        self.pool.close().await;
        let admin = PgPool::connect(&self.url).await?;
        sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .execute(&admin)
            .await?;
        admin.close().await;
        Ok(())
    }
}

fn policy(cap: u16) -> Result<FleetPolicy, Box<dyn Error>> {
    Ok(FleetPolicy::new(cap, 20, ResourceBudget::UNLIMITED)?)
}

pub async fn run(cap: u16, mode: &'static str) -> Result<TrialReceipt, String> {
    if cap < 24 {
        return Err("fleet trial capacity must be at least 24".to_owned());
    }
    let started = std::time::Instant::now();
    let lab = Lab::create().await.map_err(|error| error.to_string())?;
    let trial = AssertUnwindSafe(run_in_lab(&lab, cap, mode, started))
        .catch_unwind()
        .await;
    let cleanup = lab.cleanup().await;
    match (trial, cleanup) {
        (Ok(Ok(receipt)), Ok(())) => Ok(receipt),
        (Ok(Err(error)), Ok(())) => Err(error),
        (Err(_), Ok(())) => Err("fleet trial panicked; isolated schema was removed".to_owned()),
        (Ok(Ok(_)), Err(error)) => Err(format!("trial passed but schema cleanup failed: {error}")),
        (Ok(Err(error)), Err(cleanup)) => {
            Err(format!("{error}; schema cleanup also failed: {cleanup}"))
        }
        (Err(_), Err(cleanup)) => Err(format!(
            "fleet trial panicked; schema cleanup also failed: {cleanup}"
        )),
    }
}

async fn run_in_lab(
    lab: &Lab,
    cap: u16,
    mode: &'static str,
    started: std::time::Instant,
) -> Result<TrialReceipt, String> {
    let initial_policy = policy(cap).map_err(|error| error.to_string())?;
    fleet::ensure_fleet_schema_in(&lab.pool, &lab.schema, initial_policy)
        .await
        .map_err(|error| error.to_string())?;
    let replica_b = lab.reopen().await.map_err(|error| error.to_string())?;
    let stored = fleet::policy(&replica_b, &lab.schema)
        .await
        .map_err(|error| error.to_string())?;
    if stored.policy != initial_policy {
        return Err("replica did not observe the shared fleet policy".to_owned());
    }
    let changed_policy = fleet::set_policy(
        &lab.pool,
        &lab.schema,
        stored.generation,
        initial_policy,
        "fleet-recovery-trial",
        "verify durable policy audit reason",
    )
    .await
    .map_err(|error| error.to_string())?;
    if changed_policy.reason != "verify durable policy audit reason"
        || changed_policy.generation != stored.generation + 1
    {
        return Err(
            "policy update did not return its durable reason and next generation".to_owned(),
        );
    }
    let persisted_policy = fleet::policy(&replica_b, &lab.schema)
        .await
        .map_err(|error| error.to_string())?;
    if persisted_policy != changed_policy {
        return Err("fresh replica did not observe the persisted policy reason".to_owned());
    }

    let mut reservations = Vec::with_capacity(usize::from(cap));
    let mut attempts = 0_u64;
    let mut accepted = 0_u64;
    for index in 0..20_u16 {
        let pool = if index % 2 == 0 {
            &lab.pool
        } else {
            &replica_b
        };
        attempts += 1;
        let reservation = reserve_one(
            pool,
            lab,
            &format!("auto-{index}"),
            &format!("work-auto-{index}"),
            ModelTier::Auto,
            RUNNING_LEASE_MS,
        )
        .await?
        .ok_or_else(|| format!("Auto reservation {index} was not admitted"))?;
        let promoted = promote_one(
            pool,
            lab,
            &reservation,
            &format!("worker-auto-{index}"),
            &format!("provider-auto-{index}"),
        )
        .await?;
        accepted += 1;
        reservations.push(promoted);
    }

    attempts += 1;
    let duplicate_owner_rejected = matches!(
        reserve_attempt(
            &replica_b,
            lab,
            "auto-0",
            "work-duplicate-owner",
            ModelTier::Auto,
            ABANDONED_LEASE_MS
        )
        .await?,
        ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::DuplicateOwner)
    );
    if !duplicate_owner_rejected {
        return Err("duplicate active owner was not rejected with DuplicateOwner".to_owned());
    }

    for index in 20..cap - 1 {
        let pool = if index % 2 == 0 {
            &lab.pool
        } else {
            &replica_b
        };
        let lease_ms = if index == 20 {
            ABANDONED_LEASE_MS
        } else {
            RUNNING_LEASE_MS
        };
        attempts += 1;
        let reservation = reserve_one(
            pool,
            lab,
            &format!("auto-{index}"),
            &format!("work-auto-{index}"),
            ModelTier::Auto,
            lease_ms,
        )
        .await?
        .ok_or_else(|| format!("capacity slot {index} was not admitted"))?;
        accepted += 1;
        reservations.push(reservation);
    }
    attempts += 2;
    let (race_a, race_b) = tokio::join!(
        reserve_attempt(
            &lab.pool,
            lab,
            "race-owner-a",
            "work-race-a",
            ModelTier::Auto,
            RUNNING_LEASE_MS
        ),
        reserve_attempt(
            &replica_b,
            lab,
            "race-owner-b",
            "work-race-b",
            ModelTier::Auto,
            RUNNING_LEASE_MS
        ),
    );
    let (race_a, race_b) = (race_a?, race_b?);
    let (race_winner, waiting_loser) = match (race_a, race_b) {
        (ReserveOutcome::Granted(winner), ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::Capacity)) => (winner, None),
        (ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::Capacity), ReserveOutcome::Granted(winner)) => (winner, None),
        (ReserveOutcome::Granted(winner), ReserveOutcome::Waiting(_)) => (winner, Some(("race-owner-b", "work-race-b", &replica_b))),
        (ReserveOutcome::Waiting(_), ReserveOutcome::Granted(winner)) => (winner, Some(("race-owner-a", "work-race-a", &lab.pool))),
        _ => return Err("concurrent final-slot attempts did not produce one grant and one capacity-blocked contender".to_owned()),
    };
    accepted += 1;
    if let Some((owner, work, pool)) = waiting_loser {
        attempts += 1;
        if !matches!(
            reserve_attempt(pool, lab, owner, work, ModelTier::Auto, RUNNING_LEASE_MS).await?,
            ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::Capacity)
        ) {
            return Err("queued final-slot loser was not rejected at capacity on retry".to_owned());
        }
    }
    reservations.push(race_winner);
    attempts += 1;
    let cap_reached = matches!(
        reserve_attempt(
            &replica_b,
            lab,
            "owner-over-cap",
            "work-over-cap",
            ModelTier::Auto,
            ABANDONED_LEASE_MS
        )
        .await?,
        ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::Capacity)
    );
    if !cap_reached {
        return Err("fleet failed to reject over-capacity work with Capacity".to_owned());
    }

    let abandoned = reservations
        .get(20)
        .cloned()
        .ok_or_else(|| "missing abandoned reservation".to_owned())?;
    let abandoned_count = 1_u64;
    replica_b.close().await;
    let restarted = lab.reopen().await.map_err(|error| error.to_string())?;
    let abandoned_wait = u64::try_from(ABANDONED_LEASE_MS)
        .map_err(|error| error.to_string())?
        .checked_add(200)
        .ok_or_else(|| "abandoned lease wait overflow".to_owned())?;
    tokio::time::sleep(std::time::Duration::from_millis(abandoned_wait)).await;
    let recovered = fleet::recover_expired(&restarted, &lab.schema, cap)
        .await
        .map_err(|error| error.to_string())?;
    if recovered != abandoned_count {
        return Err(format!(
            "recovery count mismatch: expected {abandoned_count}, got {recovered}"
        ));
    }
    let recovered_reservation =
        fleet::get_reservation(&restarted, &lab.schema, &abandoned.fence.reservation_id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "recovered reservation disappeared".to_owned())?;
    if recovered_reservation.state != fleet::ReservationState::Expired {
        return Err("abandoned reservation remained active after recovery".to_owned());
    }
    for reservation in reservations.iter().skip(21) {
        let current =
            fleet::get_reservation(&restarted, &lab.schema, &reservation.fence.reservation_id)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "reserved work disappeared".to_owned())?;
        if current.state != fleet::ReservationState::Reserved {
            return Err("reservation changed state during recovery".to_owned());
        }
    }
    let mut running_after_restart = 0_u64;
    for reservation in reservations.iter().take(20) {
        let current =
            fleet::get_reservation(&restarted, &lab.schema, &reservation.fence.reservation_id)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "running reservation disappeared after restart".to_owned())?;
        if current.state != fleet::ReservationState::Running {
            return Err("fresh connection did not observe durable running workers".to_owned());
        }
        running_after_restart += 1;
    }
    let race_winner = reservations
        .last()
        .ok_or_else(|| "missing capacity-race winner".to_owned())?;
    let durable_race_winner =
        fleet::get_reservation(&restarted, &lab.schema, &race_winner.fence.reservation_id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "capacity-race winner disappeared after restart".to_owned())?;
    if durable_race_winner.state != fleet::ReservationState::Reserved {
        return Err(
            "fresh connection did not observe the durable reserved capacity-race winner".to_owned(),
        );
    }

    attempts += 1;
    let sol_reservation = reserve_one(
        &restarted,
        lab,
        "sol-owner-0",
        "work-sol-0",
        ModelTier::SolLow,
        RUNNING_LEASE_MS,
    )
    .await?
    .ok_or_else(|| "SolLow reservation was not admitted at 20 running Auto".to_owned())?;
    let sol_low = promote_one(
        &restarted,
        lab,
        &sol_reservation,
        "worker-sol-0",
        "provider-sol-0",
    )
    .await?;
    accepted += 1;
    let race_winner = reservations
        .last()
        .ok_or_else(|| "missing capacity-race winner".to_owned())?;
    let _ = promote_one(
        &restarted,
        lab,
        race_winner,
        "worker-race-winner",
        "provider-race-winner",
    )
    .await?;

    let cancel_candidate = reservations
        .get(21)
        .ok_or_else(|| "missing reserved cancellation candidate".to_owned())?;
    if cancel_candidate.state != fleet::ReservationState::Reserved {
        return Err("expected capacity cancellation candidate to remain reserved".to_owned());
    }
    let cancelled = fleet::release(
        &restarted,
        &lab.schema,
        &cancel_candidate.fence,
        fleet::TerminalOutcome::Cancelled,
    )
    .await
    .map_err(|error| error.to_string())?;
    let cancelled = cancelled
        .ok_or_else(|| "could not release one reserved slot for Auto replenishment".to_owned())?;
    if cancelled.state != fleet::ReservationState::Cancelled {
        return Err("reservation cancellation did not persist its terminal state".to_owned());
    }
    attempts += 1;
    let replenished = reserve_one(
        &restarted,
        lab,
        &abandoned.fence.owner_id,
        &abandoned.fence.work_id,
        ModelTier::Auto,
        RUNNING_LEASE_MS,
    )
    .await?
    .ok_or_else(|| "capacity was not replenished after abandoned-lease recovery".to_owned())?;
    accepted += 1;
    if replenished.fence.generation <= abandoned.fence.generation {
        return Err("reacquired reservation generation did not advance".to_owned());
    }
    let stale_writer_rejected = fleet::release(
        &restarted,
        &lab.schema,
        &abandoned.fence,
        fleet::TerminalOutcome::Cancelled,
    )
    .await
    .map_err(|error| error.to_string())?
    .is_none();
    if !stale_writer_rejected {
        return Err("stale writer released a newer reservation".to_owned());
    }

    attempts += 1;
    let full_cap_reached = matches!(
        reserve_attempt(
            &lab.pool,
            lab,
            "owner-final-over-cap",
            "work-final-over-cap",
            ModelTier::Auto,
            ABANDONED_LEASE_MS
        )
        .await?,
        ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::Capacity)
    );
    if !full_cap_reached {
        return Err(
            "replenishment exceeded fleet capacity without a Capacity rejection".to_owned(),
        );
    }
    let ratio_test_candidate = reservations
        .get(22)
        .ok_or_else(|| "missing reserved Auto for independent ratio test".to_owned())?;
    let cancelled_for_ratio = fleet::release(
        &restarted,
        &lab.schema,
        &ratio_test_candidate.fence,
        fleet::TerminalOutcome::Cancelled,
    )
    .await
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "could not free capacity for independent SolLow ratio test".to_owned())?;
    if cancelled_for_ratio.state != fleet::ReservationState::Cancelled {
        return Err("ratio-test Auto reservation did not enter terminal state".to_owned());
    }
    attempts += 1;
    let ratio_pressure_verified = match reserve_attempt(
        &restarted,
        lab,
        "sol-owner-1",
        "work-sol-1",
        ModelTier::SolLow,
        ABANDONED_LEASE_MS,
    )
    .await?
    {
        ReserveOutcome::Rejected(scarlett_core::fleet::BlockReason::SolLowRatio) => true,
        ReserveOutcome::Rejected(reason) => {
            return Err(format!(
                "second SolLow was rejected for {reason:?}, not SolLowRatio"
            ));
        }
        ReserveOutcome::Waiting(position) => {
            return Err(format!(
                "second SolLow unexpectedly queued at position {}",
                position.position
            ));
        }
        ReserveOutcome::Granted(reservation) => {
            return Err(format!(
                "second SolLow was over-admitted as {}",
                reservation.fence.reservation_id
            ));
        }
    };
    attempts += 1;
    let replacement = reserve_one(
        &restarted,
        lab,
        &ratio_test_candidate.fence.owner_id,
        &ratio_test_candidate.fence.work_id,
        ModelTier::Auto,
        RUNNING_LEASE_MS,
    )
    .await?
    .ok_or_else(|| "released Auto capacity was not restored after ratio test".to_owned())?;
    accepted += 1;
    if replacement.fence.reservation_id != ratio_test_candidate.fence.reservation_id
        || replacement.fence.generation <= ratio_test_candidate.fence.generation
    {
        return Err(
            "ratio-test Auto reservation did not reacquire its identity at a newer generation"
                .to_owned(),
        );
    }
    let mut active_reservations = 0_u64;
    let mut expected_ids = HashSet::with_capacity(usize::from(cap));
    let mut expected_reservations = Vec::with_capacity(usize::from(cap));
    expected_reservations.extend(reservations.iter().take(20));
    expected_reservations.extend(reservations.iter().skip(23));
    expected_reservations.push(&replacement);
    expected_reservations.push(&replenished);
    expected_reservations.push(&sol_low);
    for reservation in expected_reservations {
        if !expected_ids.insert(reservation.fence.reservation_id.as_str()) {
            return Err("trial expected reservation set contains a duplicate id".to_owned());
        }
        let current =
            fleet::get_reservation(&restarted, &lab.schema, &reservation.fence.reservation_id)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| {
                    "trial reservation disappeared during final accounting".to_owned()
                })?;
        match current.state {
            fleet::ReservationState::Reserved | fleet::ReservationState::Running => {
                active_reservations += 1
            }
            fleet::ReservationState::Expired
            | fleet::ReservationState::Completed
            | fleet::ReservationState::Cancelled => {
                return Err(
                    "expected trial reservation is terminal during final active accounting"
                        .to_owned(),
                );
            }
        }
    }
    let now_ms = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_millis(),
    )
    .map_err(|error| error.to_string())?;
    let snapshot = fleet::summary(&restarted, &lab.schema, now_ms, 60_000)
        .await
        .map_err(|error| error.to_string())?;
    let snapshot_active = u64::from(snapshot.ledger_running)
        .checked_add(u64::from(snapshot.reserved_slots))
        .ok_or_else(|| "status active count overflow".to_owned())?;
    if active_reservations != u64::from(cap)
        || snapshot_active != u64::from(cap)
        || active_reservations != snapshot_active
    {
        return Err(format!(
            "final active accounting mismatch: expected ids {active_reservations}, status ledger {snapshot_active}, capacity {cap}"
        ));
    }
    let running_auto = u64::from(snapshot.running_auto);
    let running_sol_low = u64::from(snapshot.running_sol_low);
    let ratio_target = running_auto / 20;
    if running_sol_low != 1 || ratio_target != 1 {
        return Err("receipt ratio counters do not match the observed trial state".to_owned());
    }
    let elapsed = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let admissions_per_second = if elapsed == 0 {
        0.0
    } else {
        (accepted as f64 / elapsed as f64) * 1_000.0
    };
    Ok(TrialReceipt {
        mode,
        capacity: cap,
        replicas: 2,
        admission_attempts: attempts,
        accepted,
        duplicate_owner_rejections: 1,
        cap_reached: true,
        recovered_abandoned: recovered,
        post_restart_active: running_after_restart,
        stale_writer_rejected,
        replenishments: 2,
        running_auto,
        running_sol_low,
        ratio_target,
        ratio_pressure_verified,
        elapsed_ms: elapsed,
        admissions_per_second,
    })
}

async fn reserve_attempt(
    pool: &PgPool,
    lab: &Lab,
    owner_id: &str,
    work_id: &str,
    model_tier: ModelTier,
    lease_ms: i64,
) -> Result<ReserveOutcome, String> {
    let tier_name = if model_tier == ModelTier::Auto {
        "auto"
    } else {
        "sol"
    };
    let reservation_id = format!("res-{work_id}");
    fleet::reserve(
        pool,
        &lab.schema,
        fleet::ReserveRequest {
            project_id: "trial-project",
            reservation_id: &reservation_id,
            work_id,
            owner_id,
            repo_id: "trial-repo",
            role: "implementer",
            provider: "ai-deals",
            model: tier_name,
            effort: Some("low"),
            model_tier,
            resources: ResourceCharge::ZERO,
            reserved_slots: 1,
            lease_ms,
        },
    )
    .await
    .map_err(|error| error.to_string())
}

async fn reserve_one(
    pool: &PgPool,
    lab: &Lab,
    owner_id: &str,
    work_id: &str,
    model_tier: ModelTier,
    lease_ms: i64,
) -> Result<Option<FleetReservation>, String> {
    match reserve_attempt(pool, lab, owner_id, work_id, model_tier, lease_ms).await? {
        ReserveOutcome::Granted(reservation) => Ok(Some(reservation)),
        ReserveOutcome::Waiting(_) | ReserveOutcome::Rejected(_) => Ok(None),
    }
}

async fn promote_one(
    pool: &PgPool,
    lab: &Lab,
    reservation: &FleetReservation,
    worker_id: &str,
    provider_run_id: &str,
) -> Result<FleetReservation, String> {
    match fleet::promote(
        pool,
        &lab.schema,
        &reservation.fence,
        worker_id,
        provider_run_id,
    )
    .await
    .map_err(|error| error.to_string())?
    {
        fleet::PromotionOutcome::Promoted(reservation) => Ok(reservation),
        fleet::PromotionOutcome::Rejected(reason) => Err(format!("promotion rejected: {reason:?}")),
    }
}
