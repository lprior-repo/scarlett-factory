use scarlett_core::fleet::ModelTier;
use serde::Serialize;
use sqlx::{PgConnection, PgPool, Row};
use thiserror::Error;

pub mod shipments;

const EVENTS_TABLE: &str = "fleet_metric_events";
const ROLLUPS_TABLE: &str = "scarlett_fleet_metric_rollups";
const MAX_EVENT_TEXT_BYTES: usize = 512;
const MAX_PRUNE_BATCH: u32 = 10_000;
const HOUR_MS: i64 = 3_600_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FleetMetricKind {
    AdmissionStarted,
    WorkerStarted,
    WorkerSettled,
    WorkerCancelled,
    LeaseExpired,
    ShipmentVerified,
}

impl FleetMetricKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::AdmissionStarted => "admission_started",
            Self::WorkerStarted => "worker_started",
            Self::WorkerSettled => "worker_settled",
            Self::WorkerCancelled => "worker_cancelled",
            Self::LeaseExpired => "lease_expired",
            Self::ShipmentVerified => "shipment_verified",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FleetMetricOutcome {
    Succeeded,
    Failed,
    Cancelled,
    Expired,
}

impl FleetMetricOutcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetMetricEvent {
    pub event_id: String,
    pub reservation_id: String,
    pub generation: i64,
    pub kind: FleetMetricKind,
    pub occurred_at_ms: i64,
    pub model_tier: ModelTier,
    pub owner_id: String,
    pub worker_id: Option<String>,
    pub outcome: Option<FleetMetricOutcome>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetThroughput {
    pub window_ms: u64,
    pub window_complete: bool,
    pub admissions_started: u64,
    pub admissions_per_minute: f64,
    pub worker_starts: u64,
    pub completions: u64,
    pub completions_per_minute: f64,
    pub completion_successes: u64,
    pub failures: u64,
    pub failures_per_minute: f64,
    pub cancellations: u64,
    pub lease_expirations: u64,
    pub verified_shipments: Option<u64>,
    pub verified_shipments_per_minute: Option<f64>,
    pub replenishments: u64,
    pub replenishments_per_minute: f64,
    pub replenishment_delay_samples: u64,
    pub replenishment_delay_complete: bool,
    pub replenishment_delay_p50_ms: Option<f64>,
    pub replenishment_delay_avg_ms: Option<f64>,
}

#[derive(Debug, Error)]
pub enum FleetMetricsError {
    #[error("invalid fleet metric event")]
    InvalidEvent,
    #[error("fleet metric event ID conflicts with a different recorded event")]
    EventIdConflict,
    #[error("invalid fleet metrics schema")]
    InvalidSchema,
    #[error("invalid fleet metrics window")]
    InvalidWindow,
    #[error("invalid fleet metrics prune cutoff")]
    InvalidPruneCutoff,
    #[error("invalid fleet metrics prune limit")]
    InvalidPruneLimit,
    #[error("fleet metric count is outside supported range")]
    CountOutOfRange,
    #[error("fleet metrics database operation failed")]
    Database(#[from] sqlx::Error),
}

pub async fn record_event_in_tx(
    tx: &mut PgConnection,
    schema: &str,
    event: &FleetMetricEvent,
) -> Result<(), FleetMetricsError> {
    validate_schema(schema)?;
    validate_event(event)?;
    let table = qualified_table(schema, EVENTS_TABLE);
    let statement = format!(
        "INSERT INTO {table} AS existing (event_id, reservation_id, generation, kind, occurred_at_ms, model_tier, owner_id, worker_id, outcome) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (event_id) DO UPDATE SET event_id = EXCLUDED.event_id WHERE existing.reservation_id = EXCLUDED.reservation_id AND existing.generation = EXCLUDED.generation AND existing.kind = EXCLUDED.kind AND existing.occurred_at_ms = EXCLUDED.occurred_at_ms AND existing.model_tier = EXCLUDED.model_tier AND existing.owner_id = EXCLUDED.owner_id AND existing.worker_id IS NOT DISTINCT FROM EXCLUDED.worker_id AND existing.outcome IS NOT DISTINCT FROM EXCLUDED.outcome RETURNING event_id"
    );
    let recorded: Option<String> = sqlx::query_scalar(&statement)
        .bind(&event.event_id)
        .bind(&event.reservation_id)
        .bind(event.generation)
        .bind(event.kind.as_str())
        .bind(event.occurred_at_ms)
        .bind(model_tier_as_str(event.model_tier))
        .bind(&event.owner_id)
        .bind(&event.worker_id)
        .bind(event.outcome.map(FleetMetricOutcome::as_str))
        .fetch_optional(tx)
        .await?;
    if recorded.is_none() {
        return Err(FleetMetricsError::EventIdConflict);
    }
    Ok(())
}

pub async fn throughput(
    pool: &PgPool,
    now_ms: i64,
    window_ms: u64,
) -> Result<FleetThroughput, FleetMetricsError> {
    throughput_in_schema(pool, "public", now_ms, window_ms).await
}

pub async fn throughput_in_schema(
    pool: &PgPool,
    schema: &str,
    now_ms: i64,
    window_ms: u64,
) -> Result<FleetThroughput, FleetMetricsError> {
    validate_schema(schema)?;
    let window_start = validated_window(now_ms, window_ms)?;
    let events = qualified_table(schema, EVENTS_TABLE);
    let rollups = qualified_table(schema, ROLLUPS_TABLE);
    let statement = format!(
        r#"WITH measured AS (
            SELECT kind, outcome, occurred_at_ms, 1::bigint AS event_count
            FROM {events}
            WHERE occurred_at_ms >= $1 AND occurred_at_ms <= $2
            UNION ALL
            SELECT rollup.kind, NULLIF(rollup.outcome, ''), rollup.bucket_start_ms, rollup.event_count
            FROM {rollups} AS rollup
            WHERE rollup.bucket_start_ms >= $1
              AND rollup.bucket_start_ms + {HOUR_MS} <= $2
        ), counts AS (
            SELECT
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'admission_started'), 0)::bigint AS admissions,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'worker_started'), 0)::bigint AS starts,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'worker_settled'), 0)::bigint AS settled,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'worker_settled' AND outcome = 'succeeded'), 0)::bigint AS successes,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'worker_settled' AND outcome = 'failed'), 0)::bigint AS failures,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'worker_cancelled'), 0)::bigint AS cancellations,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'lease_expired'), 0)::bigint AS expirations,
                COALESCE(SUM(event_count) FILTER (WHERE kind = 'shipment_verified'), 0)::bigint AS shipments
            FROM measured
        ), shipment_evidence AS (
            SELECT EXISTS (
                SELECT 1 FROM {events} WHERE kind = 'shipment_verified'
                UNION ALL
                SELECT 1 FROM {rollups} WHERE kind = 'shipment_verified'
            ) AS available
        ), coverage AS (
            SELECT NOT EXISTS (
                SELECT 1 FROM {rollups}
                WHERE bucket_start_ms < $2
                  AND bucket_start_ms + {HOUR_MS} > $1
                  AND (bucket_start_ms < $1 OR bucket_start_ms + {HOUR_MS} > $2)
            ) AS complete
        ), replenishment AS (
            SELECT started.occurred_at_ms - admitted.occurred_at_ms AS delay_ms
            FROM {events} AS started
            JOIN LATERAL (
                SELECT admission.occurred_at_ms
                FROM {events} AS admission
                WHERE admission.reservation_id = started.reservation_id
                  AND admission.generation = started.generation
                  AND admission.kind = 'admission_started'
                  AND admission.occurred_at_ms <= started.occurred_at_ms
                ORDER BY admission.occurred_at_ms DESC
                LIMIT 1
            ) AS admitted ON TRUE
            WHERE started.kind = 'worker_started'
              AND started.occurred_at_ms >= $1
              AND started.occurred_at_ms <= $2
        ), delays AS (
            SELECT
                COUNT(*) AS samples,
                percentile_cont(0.5) WITHIN GROUP (ORDER BY delay_ms)::double precision AS delay_p50,
                AVG(delay_ms)::double precision AS delay_avg
            FROM replenishment
        ), delay_coverage AS (
            SELECT NOT EXISTS (
                SELECT 1
                FROM {events} AS started
                WHERE started.kind = 'worker_started'
                  AND started.occurred_at_ms >= $1 AND started.occurred_at_ms <= $2
                  AND NOT EXISTS (
                      SELECT 1 FROM {events} AS admission
                      WHERE admission.reservation_id = started.reservation_id
                        AND admission.generation = started.generation
                        AND admission.kind = 'admission_started'
                        AND admission.occurred_at_ms <= started.occurred_at_ms
                  )
            ) AND NOT EXISTS (
                SELECT 1 FROM {rollups}
                WHERE kind IN ('admission_started', 'worker_started')
                  AND bucket_start_ms < $2 AND bucket_start_ms + {HOUR_MS} > $1
            ) AS complete
        )
        SELECT counts.admissions, counts.starts, counts.settled, counts.successes, counts.failures,
               counts.cancellations, counts.expirations, counts.shipments,
               shipment_evidence.available, coverage.complete, delays.samples,
               delay_coverage.complete AS delay_complete, delays.delay_p50, delays.delay_avg
        FROM counts CROSS JOIN shipment_evidence CROSS JOIN coverage CROSS JOIN delays
        CROSS JOIN delay_coverage"#
    );
    let row = sqlx::query(&statement)
        .bind(window_start)
        .bind(now_ms)
        .fetch_one(pool)
        .await?;
    let admissions = nonnegative_count(row.try_get("admissions")?)?;
    let starts = nonnegative_count(row.try_get("starts")?)?;
    let completions = nonnegative_count(row.try_get("settled")?)?;
    let completion_successes = nonnegative_count(row.try_get("successes")?)?;
    let failures = nonnegative_count(row.try_get("failures")?)?;
    let cancellations = nonnegative_count(row.try_get("cancellations")?)?;
    let expirations = nonnegative_count(row.try_get("expirations")?)?;
    let shipments = nonnegative_count(row.try_get("shipments")?)?;
    let shipment_available: bool = row.try_get("available")?;
    let window_complete: bool = row.try_get("complete")?;
    let replenishments = starts;
    let delay_samples = nonnegative_count(row.try_get("samples")?)?;
    let delay_complete: bool = row.try_get("delay_complete")?;
    let delay_p50: Option<f64> = row.try_get("delay_p50")?;
    let delay_avg: Option<f64> = row.try_get("delay_avg")?;
    Ok(FleetThroughput {
        window_ms,
        window_complete,
        admissions_started: admissions,
        admissions_per_minute: per_minute(admissions, window_ms),
        worker_starts: starts,
        completions,
        completions_per_minute: per_minute(completions, window_ms),
        completion_successes,
        failures,
        failures_per_minute: per_minute(failures, window_ms),
        cancellations,
        lease_expirations: expirations,
        verified_shipments: shipment_available.then_some(shipments),
        verified_shipments_per_minute: shipment_available.then(|| per_minute(shipments, window_ms)),
        replenishments,
        replenishments_per_minute: per_minute(replenishments, window_ms),
        replenishment_delay_samples: delay_samples,
        replenishment_delay_complete: delay_complete,
        replenishment_delay_p50_ms: delay_p50,
        replenishment_delay_avg_ms: delay_avg,
    })
}

pub async fn has_events_before_in_tx(
    tx: &mut PgConnection,
    schema: &str,
    cutoff_ms: i64,
) -> Result<bool, FleetMetricsError> {
    validate_schema(schema)?;
    if cutoff_ms.rem_euclid(HOUR_MS) != 0 {
        return Err(FleetMetricsError::InvalidPruneCutoff);
    }
    let events = qualified_table(schema, EVENTS_TABLE);
    let statement = format!("SELECT EXISTS (SELECT 1 FROM {events} WHERE occurred_at_ms < $1)");
    Ok(sqlx::query_scalar(&statement)
        .bind(cutoff_ms)
        .fetch_one(tx)
        .await?)
}

pub async fn prune_before_in_tx(
    tx: &mut PgConnection,
    schema: &str,
    cutoff_ms: i64,
    limit: u32,
) -> Result<u64, FleetMetricsError> {
    validate_schema(schema)?;
    if cutoff_ms.rem_euclid(HOUR_MS) != 0 {
        return Err(FleetMetricsError::InvalidPruneCutoff);
    }
    if limit == 0 || limit > MAX_PRUNE_BATCH {
        return Err(FleetMetricsError::InvalidPruneLimit);
    }
    let events = qualified_table(schema, EVENTS_TABLE);
    let rollups = qualified_table(schema, ROLLUPS_TABLE);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("scarlett:fleet-metrics-retention:{schema}"))
        .execute(&mut *tx)
        .await?;
    let statement = format!(
        r#"WITH bounded_events AS (
            SELECT event_id
            FROM {events}
            WHERE occurred_at_ms < $1
            ORDER BY occurred_at_ms, event_id
            LIMIT $2
        ), deleted AS (
            DELETE FROM {events} AS event
            USING bounded_events AS batch
            WHERE event.event_id = batch.event_id
            RETURNING floor(event.occurred_at_ms::numeric / {HOUR_MS})::bigint * {HOUR_MS} AS bucket_start_ms,
                      event.kind, COALESCE(event.outcome, '') AS outcome, event.model_tier
        ), aggregates AS (
            SELECT bucket_start_ms, kind, outcome, model_tier, COUNT(*) AS event_count
            FROM deleted
            GROUP BY bucket_start_ms, kind, outcome, model_tier
        ), rolled AS (
            INSERT INTO {rollups} AS existing (bucket_start_ms, kind, outcome, model_tier, event_count)
            SELECT bucket_start_ms, kind, outcome, model_tier, event_count
            FROM aggregates
            ON CONFLICT (bucket_start_ms, kind, outcome, model_tier)
            DO UPDATE SET event_count = existing.event_count + EXCLUDED.event_count
            RETURNING 1
        )
        SELECT (SELECT COUNT(*) FROM deleted)::bigint AS pruned_events
        WHERE (SELECT COUNT(*) FROM rolled) >= 0"#
    );
    let count: i64 = sqlx::query_scalar(&statement)
        .bind(cutoff_ms)
        .bind(i64::from(limit))
        .fetch_one(tx)
        .await?;
    nonnegative_count(count).map_err(|_| FleetMetricsError::CountOutOfRange)
}

fn validate_event(event: &FleetMetricEvent) -> Result<(), FleetMetricsError> {
    if !valid_identifier(&event.event_id)
        || !valid_identifier(&event.reservation_id)
        || !valid_identifier(&event.owner_id)
        || event.generation < 0
        || event.occurred_at_ms < 0
        || event
            .worker_id
            .as_deref()
            .is_some_and(|value| !valid_identifier(value))
        || !valid_outcome(event.kind, event.outcome)
    {
        return Err(FleetMetricsError::InvalidEvent);
    }
    Ok(())
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_EVENT_TEXT_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn valid_outcome(kind: FleetMetricKind, outcome: Option<FleetMetricOutcome>) -> bool {
    matches!(
        (kind, outcome),
        (
            FleetMetricKind::WorkerSettled,
            Some(FleetMetricOutcome::Succeeded | FleetMetricOutcome::Failed)
        ) | (
            FleetMetricKind::WorkerCancelled,
            Some(FleetMetricOutcome::Cancelled)
        ) | (
            FleetMetricKind::LeaseExpired,
            Some(FleetMetricOutcome::Expired)
        ) | (
            FleetMetricKind::AdmissionStarted
                | FleetMetricKind::WorkerStarted
                | FleetMetricKind::ShipmentVerified,
            None
        )
    )
}

const fn model_tier_as_str(model_tier: ModelTier) -> &'static str {
    match model_tier {
        ModelTier::Auto => "auto",
        ModelTier::SolLow => "sol_low",
        ModelTier::LocalGpu => "local_gpu",
        ModelTier::Mid => "mid",
        ModelTier::Smart => "smart",
    }
}

fn validate_schema(schema: &str) -> Result<(), FleetMetricsError> {
    crate::fleet_schema::is_valid_schema_identifier(schema)
        .then_some(())
        .ok_or(FleetMetricsError::InvalidSchema)
}

fn qualified_table(schema: &str, table: &str) -> String {
    format!("\"{schema}\".\"{table}\"")
}

fn validated_window(now_ms: i64, window_ms: u64) -> Result<i64, FleetMetricsError> {
    if now_ms < 0 || window_ms == 0 {
        return Err(FleetMetricsError::InvalidWindow);
    }
    let window = i64::try_from(window_ms).map_err(|_| FleetMetricsError::InvalidWindow)?;
    now_ms
        .checked_sub(window)
        .ok_or(FleetMetricsError::InvalidWindow)
}

fn nonnegative_count(value: i64) -> Result<u64, FleetMetricsError> {
    u64::try_from(value).map_err(|_| FleetMetricsError::CountOutOfRange)
}

fn per_minute(count: u64, window_ms: u64) -> f64 {
    count as f64 * 60_000.0 / window_ms as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_use_window_duration_as_the_denominator() {
        assert_eq!(per_minute(2, 30_000), 4.0);
        assert_eq!(per_minute(3, 60_000), 3.0);
        assert_eq!(per_minute(0, 120_000), 0.0);
    }

    #[test]
    fn window_rejects_zero_and_underflow() {
        assert!(matches!(
            validated_window(10, 0),
            Err(FleetMetricsError::InvalidWindow)
        ));
        assert!(matches!(
            validated_window(i64::MIN, 1),
            Err(FleetMetricsError::InvalidWindow)
        ));
        assert!(matches!(validated_window(10_000, 2_000), Ok(8_000)));
    }

    #[test]
    fn schema_validation_prevents_identifier_injection() {
        assert!(validate_schema("fleet_test").is_ok());
        assert!(matches!(
            validate_schema("bad.schema"),
            Err(FleetMetricsError::InvalidSchema)
        ));
        assert!(matches!(
            validate_schema("x\"; DROP TABLE y"),
            Err(FleetMetricsError::InvalidSchema)
        ));
        assert!(matches!(
            validate_schema(""),
            Err(FleetMetricsError::InvalidSchema)
        ));
    }

    #[test]
    fn event_validation_rejects_empty_or_oversized_identifiers() {
        let event = FleetMetricEvent {
            event_id: "event".to_owned(),
            reservation_id: "reservation".to_owned(),
            generation: 1,
            kind: FleetMetricKind::AdmissionStarted,
            occurred_at_ms: 5,
            model_tier: ModelTier::Auto,
            owner_id: "owner".to_owned(),
            worker_id: None,
            outcome: None,
        };
        assert!(validate_event(&event).is_ok());
        let invalid = FleetMetricEvent {
            owner_id: "contains prompt text".to_owned(),
            ..event.clone()
        };
        assert!(matches!(
            validate_event(&invalid),
            Err(FleetMetricsError::InvalidEvent)
        ));
        let oversized = FleetMetricEvent {
            event_id: "x".repeat(MAX_EVENT_TEXT_BYTES + 1),
            ..event.clone()
        };
        assert!(matches!(
            validate_event(&oversized),
            Err(FleetMetricsError::InvalidEvent)
        ));
        let invalid_outcome = FleetMetricEvent {
            kind: FleetMetricKind::WorkerStarted,
            outcome: Some(FleetMetricOutcome::Succeeded),
            ..event
        };
        assert!(matches!(
            validate_event(&invalid_outcome),
            Err(FleetMetricsError::InvalidEvent)
        ));
    }

    #[test]
    fn prune_requires_hour_boundary_and_bounded_batch() {
        assert_eq!(MAX_PRUNE_BATCH, 10_000);
        assert_eq!(HOUR_MS, 3_600_000);
        assert_eq!(3_600_000_i64.rem_euclid(HOUR_MS), 0);
        assert_ne!(3_600_001_i64.rem_euclid(HOUR_MS), 0);
    }
}
