use super::*;
use chrono::{Datelike, NaiveDate, Utc};
use scarlett_core::fleet::{BlockReason, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::{
    factory_dispatch_leases::{DecisionClaim, LeaseClaim, claim_deferred_decisions, claim_pending_starts_for_org},
    fleet::{LaneAdmission, ReserveOutcome, ReserveRequest, TerminalOutcome, ensure_public_fleet_schema, release, reserve_with_lane},
};
use crate::units::contract::principal::{CredentialKind, CredentialStore, NewCredential};

const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const FOREIGN: &str = "11111111-1111-1111-1111-111111111111";

const VIEWER: &str = "fixture-capacity-viewer-token";
const WORKER: &str = "fixture-capacity-worker-token";

async fn call(router: &Router, method: Method, project: &str, route: &str, payload: Option<Value>, token: Option<&str>, key: &str) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder().method(method).uri(format!("/web/factory/projects/{project}/{route}"))
        .extension(crate::connection_metadata::loopback()).header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost").header("x-scarlett-project", project)
        .header("idempotency-key", key).header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token { request = request.header(header::AUTHORIZATION, format!("Bearer {token}")); }
    let body = payload.as_ref().map(serde_json::to_vec).transpose()?.map_or_else(Body::empty, Body::from);
    let response = router.clone().oneshot(request.body(body)?).await?;
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 64 * 1024).await?;
    Ok((parts.status, serde_json::from_slice(&bytes)?))
}

async fn credentials(pool: &sqlx::PgPool) -> TestResult {
    let project = PROJECT.parse()?;
    let now = jiff::Timestamp::now();
    let store = CredentialStore::new(pool.clone());
    for (token, kind, actor, run_id) in [
        (VIEWER, CredentialKind::Token, "viewer", None),
        (WORKER, CredentialKind::Worker, "local", Some(uuid::Uuid::new_v4())),
    ] {
        store.insert(NewCredential {
            id: uuid::Uuid::new_v4(), token, kind, org_id: "local", user_id: actor,
            project_ids: &[project], default_project_id: Some(project), run_id,
            sandbox_inventory: false, run_tools: false,
            expires_at: now + jiff::Span::new().hours(1), created_at: now,
        }).await?;
    }
    Ok(())
}

async fn card(pool: &sqlx::PgPool, number: u32) -> TestResult<String> {
    let card = format!("a7100000-0000-4000-8000-{number:012}");
    let work = format!("a7200000-0000-4000-8000-{number:012}");
    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES ($1::uuid,'local',$2,'Planned item',now(),now())")
        .bind(&work).bind(PROJECT).execute(pool).await?;
    sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at)
        VALUES ($1::uuid,'local',$2,$3,'work','[\"planning\"]','[]','{}','{\"size\":\"XL\",\"planType\":\"planned\",\"flowItem\":\"feature\"}','local',now(),now())")
        .bind(&card).bind(PROJECT).bind(&work).execute(pool).await?;
    Ok(card)
}

async fn reserve_item(pool: &sqlx::PgPool, item: &str, lane_tier: &str) -> TestResult<ReserveOutcome> {
    Ok(reserve_with_lane(pool, "public", ReserveRequest {
        project_id: PROJECT, reservation_id: item, work_id: item, owner_id: "owner", repo_id: "capacity-work",
        role: "builder", provider: "ai-deals", model: "auto", effort: None, model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO, reserved_slots: 1, lease_ms: 30_000,
    }, Some(LaneAdmission { org_id: "local", tier: lane_tier })).await?)
}

fn grant(period: NaiveDate, units: i64) -> Value {
    json!({"lane":"work", "tier":"auto", "period":period, "unitKind":"items", "units":units, "reason":"Additional planned work"})
}

async fn grant_permissions(router: &Router, period: NaiveDate) -> TestResult {
    for token in [VIEWER, WORKER] {
        let (status, body) = call(router, Method::POST, PROJECT, "capacity-grants", Some(grant(period, 1)), Some(token), "reject").await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
    let (status, _) = call(router, Method::POST, FOREIGN, "capacity-grants", Some(grant(period, 1)), None, "reject").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for (month, units) in [(period.pred_opt().ok_or("no previous date")?, 1), (period, 0), (period, -1), (period, 10_001)] {
        let (status, body) = call(router, Method::POST, PROJECT, "capacity-grants", Some(grant(month, units)), None, "reject").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn owner_grant_releases_one_probation_item_without_granting_another() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &[]);
    credentials(&fx.pool).await?;
    scarlett_runtime::events::ensure_schema(&fx.pool).await?;
    ensure_public_fleet_schema(&fx.pool, FleetPolicy::new(1, 99, ResourceBudget::UNLIMITED)?).await?;
    let period = Utc::now().date_naive().with_day(1).ok_or("invalid month")?;
    for number in 1..=10 {
        let item = card(&fx.pool, number).await?;
        let ReserveOutcome::Granted(reservation) = reserve_item(&fx.pool, &item, "auto").await? else {
            return Err("probation admission must count items rather than XL weights".into());
        };
        release(&fx.pool, "public", &reservation.fence, TerminalOutcome::Succeeded).await?;
    }
    let item = card(&fx.pool, 11).await?;
    let next = card(&fx.pool, 12).await?;
    assert_eq!(reserve_item(&fx.pool, &item, "auto").await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    let (status, body) = call(&router, Method::GET, PROJECT, "capacity-holds", None, Some(VIEWER), "read").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["canManage"], false);
    assert_eq!(body["holds"], json!([{"workItemId":item,"lane":"work","tier":"auto","period":period,"unitKind":"items","unitsNeeded":1,"unitsFree":0,"reason":"capacity"}]));
    grant_permissions(&router, period).await?;
    let (status, saved) = call(&router, Method::POST, PROJECT, "capacity-grants", Some(grant(period, 1)), None, "approval").await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, replay) = call(&router, Method::POST, PROJECT, "capacity-grants", Some(grant(period, 1)), None, "approval").await?;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["grantId"], saved["grantId"]);
    let ReserveOutcome::Granted(reservation) = reserve_item(&fx.pool, &item, "auto").await? else {
        return Err("the owner grant did not make the held item eligible".into());
    };
    release(&fx.pool, "public", &reservation.fence, TerminalOutcome::Succeeded).await?;
    assert_eq!(reserve_item(&fx.pool, &next, "auto").await?, ReserveOutcome::Rejected(BlockReason::Capacity));
    let (status, holdings) = call(&router, Method::GET, PROJECT, "capacity-holds", None, None, "read").await?;
    assert_eq!(status, StatusCode::OK, "{holdings}");
    assert_eq!(holdings["holds"][0]["workItemId"], next);
    Ok(())
}

#[tokio::test]
async fn replacement_must_pass_every_pinned_check_before_reserving_work() -> TestResult {
    use scarlett_runtime::pg::fleet::FleetError;
    let fx = fixture().await?;
    let pool = &fx.pool;
    scarlett_runtime::events::ensure_schema(pool).await?;
    ensure_public_fleet_schema(pool, FleetPolicy::new(1, 99, ResourceBudget::UNLIMITED)?).await?;
    sqlx::raw_sql(include_str!("../../../../../../migrations/0588-factory-model-qualification.sql")).execute(pool).await?;
    let first = card(pool, 1).await?;
    let candidate = card(pool, 2).await?;
    let ReserveOutcome::Granted(incumbent) = reserve_item(pool, &first, "auto").await? else { return Err("missing incumbent".into()); };
    release(pool, "public", &incumbent.fence, TerminalOutcome::Succeeded).await?;
    let replacement = || reserve_with_lane(pool, "public", ReserveRequest {
        project_id: PROJECT, reservation_id: &candidate, work_id: &candidate, owner_id: "owner", repo_id: "capacity-work",
        role: "builder", provider: "ai-deals", model: "replacement", effort: None, model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO, reserved_slots: 1, lease_ms: 30_000,
    }, Some(LaneAdmission { org_id: "local", tier: "auto" }));
    assert!(matches!(replacement().await, Err(FleetError::UnqualifiedModel)));
    sqlx::query(r#"INSERT INTO scarlett_datasets (id,name,version,"organizationId","projectId","createdAt","updatedAt")
        VALUES ('checks','Checks',1,'local',$1,now(),now())"#).bind(PROJECT).execute(pool).await?;
    for (version, passed) in [(1,false),(2,true),(1,true)] {
        sqlx::query("INSERT INTO factory_model_qualifications (org_id,project_id,role,tier,baseline_provider,baseline_model,
            provider,model,dataset_id,dataset_version,checks) VALUES ('local',$1,'builder','auto','ai-deals','auto','ai-deals','replacement','checks',$2,$3)")
            .bind(PROJECT).bind(version).bind(json!([{"checkId":"one","baselinePassed":true,"replacementPassed":true},
                {"checkId":"two","baselinePassed":true,"replacementPassed":passed}])).execute(pool).await?;
        if version == 1 && passed { break; }
        assert!(matches!(replacement().await, Err(FleetError::UnqualifiedModel)));
    }
    let ReserveOutcome::Granted(approved) = replacement().await? else { return Err("qualified model was refused".into()); };
    assert_eq!(approved.model, "replacement");
    release(pool, "public", &approved.fence, TerminalOutcome::Succeeded).await?;
    Ok(())
}

async fn queued(pool: &sqlx::PgPool, item: &str) -> TestResult {
    let binding = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at) VALUES ($1,'local',$2,$3,'work',$3,$3,$3,'main','active',now())")
        .bind(binding).bind(PROJECT).bind(item).execute(pool).await?;
    sqlx::query("INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,message,status,attempts,available_at,created_at,updated_at,work_item_generation) VALUES (gen_random_uuid(),'local',$1,$2,$3,'message','pending',0,now(),now(),now(),1)")
        .bind(PROJECT).bind(binding.to_string()).bind(item).execute(pool).await?;
    sqlx::query("INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at) VALUES (gen_random_uuid(),'local',$1,$2,$2,$2,'[]','{\"type\":\"invokeSkill\",\"role\":\"work\"}','pending',0,now(),now(),now())")
        .bind(PROJECT).bind(item).execute(pool).await?;
    Ok(())
}

fn lease() -> LeaseClaim<'static> {
    let now_ms = Utc::now().timestamp_millis() + 1_000;
    LeaseClaim { owner_id: "capacity-test-worker", now_ms, lease_expires_at_ms: now_ms + 30_000, limit: 10 }
}

#[tokio::test]
async fn planning_deferral_blocks_claims_and_records_expiry_or_owner_resume() -> TestResult {
    let fx = fixture().await?;
    credentials(&fx.pool).await?;
    let router = integration_router(&fx, &[]);
    let item = card(&fx.pool, 1).await?;
    queued(&fx.pool, &item).await?;
    let route = format!("work-items/{item}/planning-defer");
    let input = json!({"reason":"Move to the next planning cycle"});
    let (status, _) = call(&router, Method::POST, PROJECT, &route, Some(input.clone()), Some(VIEWER), "viewer").await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(&router, Method::POST, PROJECT, &route, Some(input.clone()), None, "defer").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let decision = DecisionClaim { lease: lease(), lane: None };
    assert!(claim_deferred_decisions(&fx.pool, decision).await?.is_empty());
    assert!(claim_pending_starts_for_org(&fx.pool, lease(), "local").await?.is_empty());
    let mut tx = fx.pool.begin().await?;
    assert!(scarlett_runtime::adapters::work_plan_admission::admit(&mut tx, "local", PROJECT, &item).await?.is_none());
    tx.rollback().await?;
    let resume = format!("work-items/{item}/planning-resume");
    let (status, body) = call(&router, Method::POST, PROJECT, &resume, None, None, "resume").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let resumed_by: String = sqlx::query_scalar("SELECT ended_by FROM factory_planning_deferrals WHERE work_item_id=$1 AND end_reason='resumed'")
        .bind(&item).fetch_one(&fx.pool).await?;
    assert_eq!(resumed_by, "local");
    let mut tx = fx.pool.begin().await?;
    assert!(scarlett_runtime::adapters::work_plan_admission::admit(&mut tx, "local", PROJECT, &item).await?.is_some());
    tx.commit().await?;
    let (status, body) = call(&router, Method::POST, PROJECT, &route, Some(input), None, "defer-again").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query("UPDATE factory_planning_deferrals SET until_date=(clock_timestamp() AT TIME ZONE 'UTC')::date WHERE work_item_id=$1 AND ended_at IS NULL")
        .bind(&item).execute(&fx.pool).await?;
    let starts = claim_pending_starts_for_org(&fx.pool, lease(), "local").await?;
    assert_eq!(starts.first().map(|start| start.kickoff_key.as_str()), Some(item.as_str()));
    let decisions = claim_deferred_decisions(&fx.pool, decision).await?;
    assert_eq!(decisions.first().and_then(|row| row.work_item_id.as_deref()), Some(item.as_str()));
    let expired: bool = sqlx::query_scalar("SELECT ended_at IS NOT NULL FROM factory_planning_deferrals WHERE work_item_id=$1 AND end_reason='expired'")
        .bind(&item).fetch_one(&fx.pool).await?;
    assert!(expired);
    Ok(())
}

#[tokio::test]
async fn planning_deferral_and_claim_have_one_winner() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &[]);
    let item = card(&fx.pool, 1).await?;
    queued(&fx.pool, &item).await?;
    let route = format!("work-items/{item}/planning-defer");
    let (decision, claimed) = tokio::join!(
        call(&router, Method::POST, PROJECT, &route, Some(json!({"reason":"Defer next-cycle work"})), None, "race"),
        claim_pending_starts_for_org(&fx.pool, lease(), "local"),
    );
    let (status, body) = decision?;
    let claimed = claimed?;
    match status {
        StatusCode::OK => assert!(claimed.is_empty()),
        StatusCode::CONFLICT => {
            assert_eq!(body["error"], "active_run");
            assert_eq!(claimed.first().map(|claim| claim.kickoff_key.as_str()), Some(item.as_str()));
        }
        _ => panic!("unexpected deferral status {status}: {body}"),
    }
    Ok(())
}
