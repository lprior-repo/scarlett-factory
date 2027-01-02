use chrono::NaiveDate;
use scarlett_core::fleet::{BlockReason, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{
    FleetReservation, LaneAdmission, ReserveOutcome, ReserveRequest, TerminalOutcome,
    ensure_public_fleet_schema, get_reservation, lane_capacity::{grant_capacity, read_hold},
    release_with_lane, reserve_with_lane,
};
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG: &str = "org";
const PROJECT: &str = "10000000-0000-4000-8000-000000000001";
const TIER: &str = "base";
const LANE: &str = "delivery";

async fn setup(pool: &PgPool) -> TestResult {
    for sql in [
        include_str!("../../../migrations/whole-schema-boards.sql"),
        include_str!("../../../migrations/0547-work-item-landings.sql"),
        include_str!("../../../migrations/0553-lane-admissions.sql"),
        include_str!("../../../migrations/0554-landing-capacity-dimensions.sql"),
        include_str!("../../../migrations/0632-routing-landings.sql"),
        include_str!("../src/events/schema.sql"),
    ] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    let policy = FleetPolicy::new(32, 99, ResourceBudget {
        builds: 32, gpu_slots: 1, memory_bytes: 1024, disk_bytes: 1024,
    })?;
    ensure_public_fleet_schema(pool, policy).await?;
    Ok(())
}

async fn card(pool: &PgPool, size: Option<&str>, lane: Option<&str>) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("WITH item AS (SELECT gen_random_uuid() AS id)
        INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,metadata,
            stages,stage_history,sessions,created_by,created_at,updated_at)
        SELECT id,$1,$2,id::text,$3,jsonb_build_object('planType','planned','size',$4::text),
            '[]','[]','[]','owner',now(),now() FROM item RETURNING id::text")
        .bind(ORG).bind(PROJECT).bind(lane).bind(size).fetch_one(pool).await
}

async fn start(pool: &PgPool, item: &str, tier: &str) -> Result<ReserveOutcome, scarlett_runtime::pg::fleet::FleetError> {
    let reservation = format!("r-{item}");
    let request = ReserveRequest {
        project_id: PROJECT, reservation_id: &reservation, work_id: item, owner_id: item,
        repo_id: LANE, role: "builder", provider: "test", model: "test", effort: None,
        model_tier: ModelTier::Auto, resources: ResourceCharge { builds: 1, ..ResourceCharge::ZERO },
        reserved_slots: 1, lease_ms: 30_000,
    };
    reserve_with_lane(pool, "public", request, Some(LaneAdmission { org_id: ORG, tier }))
        .await
}

fn granted(result: ReserveOutcome) -> TestResult<FleetReservation> {
    match result {
        ReserveOutcome::Granted(reservation) => Ok(reservation),
        rejected => Err(format!("expected reservation: {rejected:?}").into()),
    }
}

async fn held(pool: &PgPool, item: &str, unit: &str, needed: i64, free: i64, reason: &str) -> TestResult {
    let row = read_hold(pool, ORG, PROJECT, item).await?.ok_or("expected visible hold")?;
    assert_eq!(row.tier, TIER);
    assert_eq!((row.unit_kind.as_str(), row.units_needed, row.units_free, row.reason.as_str()),
        (unit, needed, free, reason));
    assert!(get_reservation(pool, "public", &format!("r-{item}")).await?.is_none());
    Ok(())
}

async fn land(pool: &PgPool, item: &str, size: &str, current: bool) -> TestResult {
    sqlx::query("INSERT INTO factory_work_item_landings (org_id,factory_project_id,work_item_id,run_id,
        merge_commit_sha,landing_tier,attempts,costs_complete,landed_at,lane,size,planned)
        VALUES ($1,$2,$3,gen_random_uuid(),'sha',$4,1,true,
            (date_trunc('month',now() AT TIME ZONE 'UTC') - CASE WHEN $7 THEN interval '0' ELSE interval '1 day' END)
                AT TIME ZONE 'UTC',$5,$6,true)")
        .bind(ORG).bind(PROJECT).bind(item).bind(TIER).bind(LANE).bind(size).bind(current)
        .execute(pool).await?;
    Ok(())
}

async fn month(pool: &PgPool, current: bool) -> Result<NaiveDate, sqlx::Error> {
    sqlx::query_scalar("SELECT ((date_trunc('month',now() AT TIME ZONE 'UTC'))
        - CASE WHEN $1 THEN interval '0' ELSE interval '1 month' END)::date")
        .bind(current).fetch_one(pool).await
}

async fn grant(pool: &PgPool, month: NaiveDate, kind: &str, units: i64, key: &str)
    -> Result<uuid::Uuid, sqlx::Error>
{
    grant_capacity(pool, ORG, PROJECT, LANE, TIER, month, kind, units, "owner", "approved scope", key).await
}

#[sqlx::test(migrations = false)]
#[ignore = "needs a disposable DATABASE_URL"]
async fn probation_admits_xl_holds_eleventh_and_switches_mid_month(pool: PgPool) -> TestResult {
    setup(&pool).await?;
    for index in 0..9 {
        land(&pool, &format!("historical-{index}"), "M", false).await?;
    }
    let xl = card(&pool, Some("XL"), Some(LANE)).await?;
    let first = granted(start(&pool, &xl, TIER).await?)?;
    for _ in 0..9 {
        let item = card(&pool, Some("XS"), Some(LANE)).await?;
        granted(start(&pool, &item, TIER).await?)?;
    }
    let item = card(&pool, Some("XS"), Some(LANE)).await?;
    assert_eq!(start(&pool, &item, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    held(&pool, &item, "items", 1, 0, "capacity").await?;
    let period = month(&pool, true).await?;
    let unused = grant(&pool, period, "items", 2, "old-mode").await?;

    land(&pool, &xl, "XL", true).await?;
    assert!(matches!(grant(&pool, period, "items", 2, "stale-mode").await, Err(sqlx::Error::Protocol(_))));
    let expiration: String = sqlx::query_scalar("SELECT reason FROM factory_lane_capacity_grant_expirations WHERE grant_id=$1")
        .bind(unused).fetch_one(&pool).await?;
    assert_eq!(expiration, "probation_completed");
    let xl_two = card(&pool, Some("XL"), Some(LANE)).await?;
    granted(start(&pool, &xl_two, TIER).await?)?;
    let medium = card(&pool, Some("M"), Some(LANE)).await?;
    assert_eq!(start(&pool, &medium, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    held(&pool, &medium, "size_units", 3, 2, "capacity").await?;
    let small = card(&pool, Some("S"), Some(LANE)).await?;
    granted(start(&pool, &small, TIER).await?)?;
    assert_eq!(start(&pool, &item, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    held(&pool, &item, "size_units", 1, 0, "capacity").await?;
    grant(&pool, period, "size_units", 1, "current-mode").await?;
    granted(start(&pool, &item, TIER).await?)?;
    assert!(read_hold(&pool, ORG, PROJECT, &item).await?.is_none());
    assert_eq!(get_reservation(&pool, "public", &first.fence.reservation_id).await?, Some(first));
    granted(start(&pool, &medium, "escalated").await?)?;
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs a disposable DATABASE_URL"]
async fn one_current_grant_unit_is_consumed_atomically_and_release_allows_retry(pool: PgPool) -> TestResult {
    setup(&pool).await?;
    for index in 0..10 {
        land(&pool, &format!("historical-{index}"), "XS", false).await?;
    }
    for size in ["XL", "S"] {
        let item = card(&pool, Some(size), Some(LANE)).await?;
        granted(start(&pool, &item, TIER).await?)?;
    }
    let a = card(&pool, Some("XS"), Some(LANE)).await?;
    let b = card(&pool, Some("XS"), Some(LANE)).await?;
    assert_eq!(start(&pool, &a, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    assert!(matches!(grant(&pool, month(&pool, false).await?, "size_units", 5, "expired").await,
        Err(sqlx::Error::Protocol(_))));
    assert_eq!(start(&pool, &a, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    let period = month(&pool, true).await?;
    let id = grant(&pool, period, "size_units", 1, "extra").await?;
    assert_eq!(grant(&pool, period, "size_units", 1, "extra").await?, id);
    let (left, right) = tokio::join!(start(&pool, &a, TIER), start(&pool, &b, TIER));
    let (left, right) = (left?, right?);
    let (winner, waiting) = if matches!(left, ReserveOutcome::Granted(_)) { (left, (&b, right)) }
        else { (right, (&a, left)) };
    let turn = granted(winner)?;
    assert_eq!(waiting.1, ReserveOutcome::Rejected(BlockReason::Capacity));
    held(&pool, waiting.0, "size_units", 1, 0, "capacity").await?;
    assert!(release_with_lane(&pool, "public", &turn.fence, TerminalOutcome::Cancelled, ORG, PROJECT)
        .await?.is_some());
    granted(start(&pool, waiting.0, TIER).await?)?;
    assert!(read_hold(&pool, ORG, PROJECT, waiting.0).await?.is_none());
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs a disposable DATABASE_URL"]
async fn incomplete_planned_dimensions_are_held_and_repaired_sizes_can_run(pool: PgPool) -> TestResult {
    setup(&pool).await?;
    for (size, lane, reason) in [
        (Some("XL"), None, "missing_lane"), (None, Some(LANE), "missing_size"),
        (Some("XXL"), Some(LANE), "unknown_size"),
    ] {
        let item = card(&pool, size, lane).await?;
        assert_eq!(start(&pool, &item, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
        held(&pool, &item, "items", 1, 0, reason).await?;
        sqlx::query("UPDATE factory_board_items SET board=$1,metadata=jsonb_set(metadata,'{size}','\"S\"')
            WHERE id::text=$2").bind(LANE).bind(&item).execute(&pool).await?;
        granted(start(&pool, &item, TIER).await?)?;
        assert!(read_hold(&pool, ORG, PROJECT, &item).await?.is_none());
    }
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs a disposable DATABASE_URL"]
async fn expired_unstarted_reservation_returns_capacity_to_another_item(pool: PgPool) -> TestResult {
    setup(&pool).await?;
    let mut first = None;
    for _ in 0..10 {
        let item = card(&pool, Some("XS"), Some(LANE)).await?;
        let reservation = granted(start(&pool, &item, TIER).await?)?;
        if first.is_none() {
            first = Some(reservation);
        }
    }
    let next = card(&pool, Some("XL"), Some(LANE)).await?;
    assert_eq!(start(&pool, &next, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    let first = first.ok_or("expected admitted item")?;
    sqlx::query("UPDATE public.scarlett_fleet_reservations SET lease_expires_at_ms=0 WHERE reservation_id=$1")
        .bind(&first.fence.reservation_id).execute(&pool).await?;
    granted(start(&pool, &next, TIER).await?)?;
    assert!(read_hold(&pool, ORG, PROJECT, &next).await?.is_none());
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs a disposable DATABASE_URL"]
async fn lane_grant_leaves_exhausted_money_budget_enforced(pool: PgPool) -> TestResult {
    use scarlett_runtime::pg::{
        cost_control::{CostError, DispatchCostContext, authorize_dispatch_in, get_budget},
        work_item_funding::AttemptIdentity,
    };
    use uuid::Uuid;

    setup(&pool).await?;
    for sql in [
        include_str!("../../../migrations/0451-cost-controls.sql"),
        include_str!("../../../migrations/0462-cost-dispatch-approval.sql"),
        include_str!("../../../migrations/0620-budget-nodes.sql"),
        "CREATE TABLE projects (org_id text,id uuid,created_by text)",
    ] {
        sqlx::raw_sql(sql).execute(&pool).await?;
    }
    let project = Uuid::parse_str(PROJECT)?;
    let budget = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_cost_budgets
        (id,org_id,project_id,owner_id,tier,unit,period,limit_amount)
        VALUES ($1,$2,$3,'owner','mid','microUsd','monthly',100)")
        .bind(budget).bind(ORG).bind(project).execute(&pool).await?;
    let at = jiff::Timestamp::now();
    let context = DispatchCostContext {
        project_id: project, role: "builder", tier: "mid", requested_by: "owner",
        owner_id: "owner", approval_id: Uuid::nil(), provider: "test", model: "test",
        grant_microusd: 100, at,
    };
    for _ in 0..10 {
        let item = card(&pool, Some("XS"), Some(LANE)).await?;
        granted(start(&pool, &item, TIER).await?)?;
    }
    let item = card(&pool, Some("XL"), Some(LANE)).await?;
    let identity = AttemptIdentity {
        pending_start_id: Uuid::new_v4().to_string(), org_id: ORG.into(),
        factory_project_id: PROJECT.into(), work_item_id: item.clone(),
        work_item_generation: 1, attempt_ordinal: 1, parent: None,
        lease_owner: "worker".into(), claim_generation: 1,
    };
    let previous = AttemptIdentity { pending_start_id: Uuid::new_v4().to_string(), ..identity.clone() };
    let mut tx = pool.begin().await?;
    authorize_dispatch_in(&mut tx, &previous, context).await?;
    tx.commit().await?;
    assert_eq!(start(&pool, &item, TIER).await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    grant(&pool, month(&pool, true).await?, "items", 1, "lane-only").await?;
    let admitted = granted(start(&pool, &item, TIER).await?)?;
    let mut tx = pool.begin().await?;
    assert!(matches!(authorize_dispatch_in(&mut tx, &identity, context).await, Err(CostError::LimitExceeded)));
    let snapshot = get_budget(&mut tx, ORG, project, budget, at).await?;
    assert_eq!((snapshot.reserved, snapshot.remaining), (100, Some(0)));
    tx.rollback().await?;
    assert!(release_with_lane(&pool, "public", &admitted.fence, TerminalOutcome::Cancelled, ORG, PROJECT)
        .await?.is_some());
    let next = card(&pool, Some("XL"), Some(LANE)).await?;
    granted(start(&pool, &next, TIER).await?)?;
    Ok(())
}
