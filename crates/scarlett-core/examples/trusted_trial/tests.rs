use super::*;
use chrono::{Duration, TimeZone};
use serde_json::json;

const REV: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TREE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";
const REMOTE: &str = "https://example.invalid/repo.git";
const TARGET: &str = "refs/heads/main";
const OWNER: &str = "factory:worker:1:1:00000000-0000-4000-8000-000000000001";

async fn fixture(pool: &PgPool) -> Manifest {
    for migration in [
        include_str!("../../../../migrations/whole-schema-scarlett.sql"),
        include_str!("../../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../../migrations/factory-publication-receipts.sql"),
        include_str!("../../../../migrations/protected-publication-effects.sql"),
        include_str!("../../../../migrations/factory-manual-run-consent.sql"),
        include_str!("../../../../migrations/factory-work-item-funding.sql"),
        include_str!("../../../../migrations/factory-work-item-attempt-archive.sql"),
        include_str!("../../../../migrations/0518-accepted-outcomes.sql"),
        include_str!("../../../../migrations/0533-worker-identities.sql"),
        include_str!("../../../scarlett-runtime/src/events/schema.sql"),
        include_str!("../../../../migrations/0557-trusted-trial-outcomes.sql"),
    ] {
        sqlx::raw_sql(migration).execute(pool).await.expect("trial fixture migration");
    }
    Manifest {
        org_id: "org".into(), trial_id: "trial".into(), baseline_project: "left".into(), candidate_project: "right".into(),
        observation_start: Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap(),
        observation_end: Utc.with_ymd_and_hms(2020, 1, 1, 4, 0, 0).unwrap(),
        members: vec![Member { id: "outcome".into(), baseline_item: "left-card".into(), candidate_item: "right-card".into(),
            revision: REV.into(), baseline_repository: REMOTE.into(), baseline_destination: TARGET.into(),
            candidate_repository: REMOTE.into(), candidate_destination: TARGET.into(), weight: 7,
            clauses: BTreeSet::from(["contract:matched".into()]), gates: BTreeSet::from(["passes".into()]) }],
    }
}

async fn historical_manifest(pool: &PgPool, m: &Manifest) {
    sqlx::query("INSERT INTO factory_trial_manifests (org_id,trial_id,observation_start,observation_end,frozen_at,manifest)
        VALUES ($1,$2,$3,$4,$3-interval '1 minute',$5)").bind(&m.org_id).bind(&m.trial_id).bind(m.observation_start)
        .bind(m.observation_end).bind(sqlx::types::Json(m)).execute(pool).await.unwrap();
}

struct Seed<'a> {
    project: &'a str,
    seq: u8,
    receipt: bool,
    clauses: bool,
    manual: bool,
    hours: i64,
    attempts: i32,
    amount: i64,
}

impl<'a> Seed<'a> {
    fn new(project: &'a str, seq: u8) -> Self {
        Self {project,seq,receipt:true,clauses:true,manual:false,hours:2,attempts:1,amount:1_000_000}
    }
}

async fn integration(pool: &PgPool, m: &Manifest, f: Seed<'_>) {
    let q = m.observation_start;
    let finished = q + Duration::hours(f.hours);
    let queued = q;
    let started = q + Duration::minutes(15);
    let n = f.seq;
    let project = f.project;
    let item = format!("{project}-card");
    let pending = format!("00000000-0000-4000-8000-{n:012x}");
    let binding = format!("00000000-0000-4000-8001-{n:012x}");
    let decision = format!("00000000-0000-4000-8002-{n:012x}");
    let effect = format!("{n:064x}");
    let run = format!("run-{n}");
    sqlx::query("INSERT INTO factory_run_bindings (id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at)
        VALUES ($1::uuid,'org',$2,$3,'build','thread','resource','session','main','active',$4)")
        .bind(&binding).bind(project).bind(&item).bind(queued).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,work_item_id,evaluation_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at,approved_by)
        VALUES ($1::uuid,'org',$2,$3,$1::text,$1::text,'[]','{}','sent',1,$4,$4,$4,$5)")
        .bind(&decision).bind(project).bind(&item).bind(queued).bind(f.manual.then_some("alice")).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,status,attempts,claim_generation,available_at,created_at,updated_at)
        VALUES ($1::uuid,'org',$2,$3,'decision:'||$4||':0','sent',$5,1,$6,$6,$7)")
        .bind(&pending).bind(project).bind(&binding).bind(&decision).bind(f.attempts).bind(queued).bind(finished).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO factory_open_runs (kickoff_id,binding_id,role,started_by,org_id,factory_project_id,work_item_id,session_id,thread_id,branch,owner_id,started_at,created_at)
        VALUES ($1,$2,'build',$3,'org',$4,$5,'session','thread','main',$6,$7,$8)")
        .bind(&run).bind(&binding).bind(if f.manual {"alice"} else {"factory-rule-dispatcher"})
        .bind(project).bind(&item).bind(OWNER).bind(started.timestamp_millis()).bind(started).execute(pool).await.unwrap();
    let seal_at = finished - Duration::minutes(10);
    for attempt in 1..=f.attempts {
        let ticket = format!("00000000-0000-4000-{n:04x}-{attempt:012x}");
        sqlx::query("INSERT INTO factory_work_item_funding_reservations (pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,granted_microusd,remaining_microusd)
            VALUES ($1::uuid,'org',$2,$3,1,$4,$5,1,$6,0)").bind(&pending).bind(project).bind(&item).bind(i64::from(attempt)).bind(OWNER).bind(f.amount).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO factory_work_item_funding_tickets (ticket_id,pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,call_number,provider,model,scope,reserved_microusd,actual_microusd,status,created_at,updated_at)
            VALUES ($1::uuid,$2::uuid,'org',$3,$4,1,$5,$6,1,1,'provider','model','scope',$7,$7,'settled',$8,$9)")
            .bind(ticket).bind(&pending).bind(project).bind(&item).bind(i64::from(attempt)).bind(OWNER).bind(f.amount).bind(started).bind(finished).execute(pool).await.unwrap();
    }
    landed(pool, &f, &pending, &binding, &effect, &run, &item, seal_at, finished).await;
}

async fn landed(pool: &PgPool, f: &Seed<'_>, pending: &str, binding: &str, effect: &str, run: &str,
    item: &str, seal_at: DateTime<Utc>, finished: DateTime<Utc>) {
    let verification = f.receipt.then(|| json!({"task_id":pending,"generation":1,"tree":TREE,"base":REV,"repository":REMOTE,"branch":"candidate",
        "policy":"scarlett-cargo-v1","author_id":OWNER,"reviewer_id":"independent","approved":true,"formatted":true,"passed":1,"failed":0,"ignored":0,
        "required_tests":["passes"],"clause_evidence":{"contract:matched":if f.clauses {"tested"} else {"unknown"}}}));
    sqlx::query("INSERT INTO factory_publication_receipts (run_id,pending_start_id,binding_id,org_id,factory_project_id,lease_owner,attempt,claim_generation,remote,target,revision,tree,protected_effect_id,parent,created_at,verifier_enrollment,trial_verification)
        VALUES ($1,$2::uuid,$3,'org',$4,$5,$6,1,$7,$8,$9,$10,$11,$12,$13,gen_random_uuid(),$14)")
        .bind(run).bind(pending).bind(binding).bind(f.project).bind(OWNER).bind(f.attempts).bind(REMOTE).bind(TARGET)
        .bind(COMMIT).bind(TREE).bind(effect).bind(REV).bind(seal_at).bind(verification).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO scarlett_protected_publication_effects (effect_id,task_id,generation,repository,destination,candidate_branch,expected_previous,tree,candidate_commit,message,author_id,approver_id,outcome,created_at,published_at)
        VALUES ($1,$2,1,$3,$4,'candidate',$5,$6,$7,'message','author','reviewer','published',$8,$9)")
        .bind(effect).bind(pending).bind(REMOTE).bind(TARGET).bind(REV).bind(TREE).bind(COMMIT).bind(seal_at).bind(finished).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,org_id,factory_project_id,work_item_id,run_id,role,attempt,at,recorded_at,detail)
        VALUES ($1,'publish','org',$2,$3,$1,'build',$4,$5,$5,$6)")
        .bind(run).bind(f.project).bind(item).bind(i64::from(f.attempts)).bind(finished)
        .bind(json!({"kind":"protected_integration","commit":COMMIT,"tree":TREE})).execute(pool).await.unwrap();
}

async fn record(pool: &PgPool) -> Report {
    capture(pool, "org", "trial").await.unwrap();
    report(pool, "org", "trial").await.unwrap()
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn manifest_cannot_change_after_start(pool: PgPool) {
    let mut m = fixture(&pool).await;
    assert!(freeze(&pool, &m).await.is_err());
    let mut future = m.clone();
    future.trial_id = "next".into();
    future.observation_start = Utc::now() + Duration::hours(1);
    future.observation_end = future.observation_start + Duration::hours(1);
    freeze(&pool, &future).await.unwrap();
    assert!(matches!(freeze(&pool, &future).await, Err(Error::Frozen)));
    historical_manifest(&pool, &m).await;
    m.members[0].weight = 99;
    let update = sqlx::query("UPDATE factory_trial_manifests SET manifest=$1 WHERE trial_id='trial'")
        .bind(sqlx::types::Json(&m)).execute(&pool).await;
    assert_eq!(update.unwrap_err().as_database_error().unwrap().code().as_deref(), Some("23514"));
    assert_eq!(record(&pool).await.manifest.members[0].weight, 7);
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn weighted_outcomes_include_charges_from_unsuccessful_attempts(pool: PgPool) {
    let m = fixture(&pool).await;
    historical_manifest(&pool, &m).await;
    integration(&pool, &m, Seed::new("left", 1)).await;
    integration(&pool, &m, Seed {attempts:2, ..Seed::new("right", 2)}).await;
    let r = record(&pool).await;
    assert_eq!((r.baseline.accepted_weight,r.candidate.accepted_weight), (7,7));
    assert_eq!(r.candidate.cost_microusd, Some(2_000_000));
    assert_eq!(r.candidate.outcomes_per_dollar, Some(3.5));
    assert_eq!(r.productivity_ratio, Some(0.5));
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn zero_accepted_baseline_is_indeterminate(pool: PgPool) {
    let m = fixture(&pool).await;
    historical_manifest(&pool, &m).await;
    integration(&pool, &m, Seed {receipt:false, ..Seed::new("left", 1)}).await;
    integration(&pool, &m, Seed::new("right", 2)).await;
    let r = record(&pool).await;
    assert_eq!(r.baseline.outcomes_per_dollar, Some(0.0));
    assert_eq!(r.candidate.accepted_weight, 7);
    assert_eq!(r.productivity_ratio, None);
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn throughput_spans_queue_and_retry_settlement(pool: PgPool) {
    let m = fixture(&pool).await;
    historical_manifest(&pool, &m).await;
    integration(&pool, &m, Seed {attempts:2, hours:3, ..Seed::new("right", 2)}).await;
    let r = record(&pool).await;
    assert_eq!(r.evidence.candidate[0].retries, 1);
    assert_eq!(r.evidence.candidate[0].queued_at, Some(m.observation_start));
    assert_eq!(r.candidate.elapsed_hours, 3.0);
    assert_eq!(r.candidate.integrations_per_hour, 1.0/3.0);
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn duplicate_integrations_cannot_inflate_frozen_boundary(pool: PgPool) {
    let m = fixture(&pool).await;
    historical_manifest(&pool, &m).await;
    integration(&pool, &m, Seed {hours:1, ..Seed::new("right", 2)}).await;
    integration(&pool, &m, Seed::new("right", 3)).await;
    let r = record(&pool).await;
    assert_eq!(r.candidate.integrations, 1);
    assert_eq!(r.candidate.accepted_weight, 7);
    assert_eq!(r.candidate.cost_microusd, Some(2_000_000));
    assert_eq!(r.evidence.candidate[0].accepted.as_ref().unwrap().run_id, "run-2");
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn speedup_is_suppressed_when_candidate_misses_a_pinned_clause(pool: PgPool) {
    let m = fixture(&pool).await;
    historical_manifest(&pool, &m).await;
    integration(&pool, &m, Seed::new("left", 1)).await;
    integration(&pool, &m, Seed {hours:1, clauses:false, ..Seed::new("right", 2)}).await;
    let r = record(&pool).await;
    assert_eq!(r.baseline.accepted_weight, 7);
    assert_eq!(r.candidate.elapsed_hours, 1.0);
    assert_eq!(r.candidate.unresolved, 1);
    assert_eq!(r.measured_speedup, None);
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn missing_receipt_is_refused_and_manual_origin_differs(pool: PgPool) {
    let m = fixture(&pool).await;
    historical_manifest(&pool, &m).await;
    integration(&pool, &m, Seed {manual:true, ..Seed::new("left", 1)}).await;
    integration(&pool, &m, Seed {receipt:false, hours:1, ..Seed::new("right", 2)}).await;
    integration(&pool, &m, Seed::new("right", 3)).await;
    let r = record(&pool).await;
    assert_eq!(r.baseline.manual, 1);
    assert_eq!(r.candidate.autonomous, 1);
    assert_eq!(r.evidence.candidate[0].accepted.as_ref().unwrap().run_id, "run-3");
    assert_eq!(r.measured_speedup, None);
}
