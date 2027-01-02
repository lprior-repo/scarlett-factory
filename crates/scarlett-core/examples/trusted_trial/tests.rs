use super::*;
use chrono::{Duration, TimeZone};
use serde_json::json;
use ring::{rand::SystemRandom, signature::{Ed25519KeyPair, KeyPair}};

const REV: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TREE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";
const REMOTE: &str = "https://example.invalid/repo.git";
const TARGET: &str = "refs/heads/main";
const OWNER: &str = "factory:worker:1:1:00000000-0000-4000-8000-000000000001";

async fn fixture(pool: &PgPool) -> Result<Manifest, Error> {
    for migration in [
        include_str!("../../../../migrations/whole-schema-scarlett.sql"),
        include_str!("../../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../../migrations/whole-schema-boards.sql"),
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
        sqlx::raw_sql(migration).execute(pool).await?;
    }
    Ok(Manifest {
        org_id: "org".into(), trial_id: "trial".into(), baseline_project: "left".into(), candidate_project: "right".into(),
        observation_start: Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).single().ok_or(Error::Invalid("trial start"))?,
        observation_end: Utc.with_ymd_and_hms(2020, 1, 1, 4, 0, 0).single().ok_or(Error::Invalid("trial end"))?,
        members: vec![Member { id: "outcome".into(), baseline_item: "left-card".into(), candidate_item: "right-card".into(),
            revision: REV.into(), baseline_repository: REMOTE.into(), baseline_destination: TARGET.into(),
            candidate_repository: REMOTE.into(), candidate_destination: TARGET.into(), weight: 7,
            clauses: BTreeSet::from(["contract:matched".into()]), gates: BTreeSet::from(["passes".into()]) }],
    })
}

async fn historical_manifest(pool: &PgPool, m: &Manifest) -> Result<(), Error> {
    sqlx::query("INSERT INTO factory_trial_manifests (org_id,trial_id,observation_start,observation_end,frozen_at,manifest)
        VALUES ($1,$2,$3,$4,$3-interval '1 minute',$5)").bind(&m.org_id).bind(&m.trial_id).bind(m.observation_start)
        .bind(m.observation_end).bind(sqlx::types::Json(m)).execute(pool).await?;
    Ok(())
}

struct Seed<'a> {
    project: &'a str,
    seq: u8,
    receipt: bool,
    tamper: bool,
    clauses: bool,
    manual: bool,
    hours: i64,
    attempts: i32,
    amount: i64,
}

impl<'a> Seed<'a> {
    fn new(project: &'a str, seq: u8) -> Self {
        Self {project,seq,receipt:true,tamper:false,clauses:true,manual:false,hours:2,attempts:1,amount:1_000_000}
    }
}

async fn integration(pool: &PgPool, m: &Manifest, f: Seed<'_>) -> Result<(), Error> {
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
        .bind(&binding).bind(project).bind(&item).bind(queued).execute(pool).await?;
    sqlx::query("INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,work_item_id,evaluation_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at,approved_by)
        VALUES ($1::text::uuid,'org',$2,$3,$1::text,$1::text,'[]','{}','sent',1,$4,$4,$4,$5)")
        .bind(&decision).bind(project).bind(&item).bind(queued).bind(f.manual.then_some("alice")).execute(pool).await?;
    sqlx::query("INSERT INTO factory_pending_starts (id,org_id,factory_project_id,binding_id,kickoff_key,status,attempts,claim_generation,available_at,created_at,updated_at)
        VALUES ($1::uuid,'org',$2,$3,'decision:'||$4::text||':0','sent',$5,1,$6,$6,$7)")
        .bind(&pending).bind(project).bind(&binding).bind(&decision).bind(f.attempts).bind(queued).bind(finished).execute(pool).await?;
    sqlx::query("INSERT INTO factory_open_runs (kickoff_id,binding_id,role,started_by,org_id,factory_project_id,work_item_id,session_id,thread_id,branch,owner_id,started_at,created_at)
        VALUES ($1,$2,'build',$3,'org',$4,$5,'session','thread','main',$6,$7,$8)")
        .bind(&run).bind(&binding).bind(if f.manual {"alice"} else {"factory-rule-dispatcher"})
        .bind(project).bind(&item).bind(OWNER).bind(started.timestamp_millis()).bind(started).execute(pool).await?;
    let seal_at = finished - Duration::minutes(10);
    for attempt in 1..=f.attempts {
        let ticket = format!("00000000-0000-4000-{n:04x}-{attempt:012x}");
        sqlx::query("INSERT INTO factory_work_item_funding_reservations (pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,granted_microusd,remaining_microusd)
            VALUES ($1::uuid,'org',$2,$3,1,$4,$5,1,$6,0)").bind(&pending).bind(project).bind(&item).bind(i64::from(attempt)).bind(OWNER).bind(f.amount).execute(pool).await?;
        sqlx::query("INSERT INTO factory_work_item_funding_tickets (ticket_id,pending_start_id,org_id,factory_project_id,work_item_id,work_item_generation,attempt_ordinal,lease_owner,claim_generation,call_number,provider,model,scope,reserved_microusd,actual_microusd,status,created_at,updated_at)
            VALUES ($1::uuid,$2::uuid,'org',$3,$4,1,$5,$6,1,1,'provider','model','scope',$7,$7,'settled',$8,$9)")
            .bind(ticket).bind(&pending).bind(project).bind(&item).bind(i64::from(attempt)).bind(OWNER).bind(f.amount).bind(started).bind(finished).execute(pool).await?;
    }
    landed(pool, &Landing { seed: &f, pending: &pending, binding: &binding, effect: &effect, run: &run, item: &item, seal_at, finished }).await?;
    Ok(())
}

struct Landing<'a> {
    seed: &'a Seed<'a>,
    pending: &'a str,
    binding: &'a str,
    effect: &'a str,
    run: &'a str,
    item: &'a str,
    seal_at: DateTime<Utc>,
    finished: DateTime<Utc>,
}

async fn landed(pool: &PgPool, landing: &Landing<'_>) -> Result<(), Error> {
    let Landing { seed: f, pending, binding, effect, run, item, seal_at, finished } = *landing;
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|err| Error::Io(std::io::Error::other(format!("trial key generation: {err:?}"))))?;
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|err| Error::Io(std::io::Error::other(format!("trial key decoding: {err:?}"))))?;
    let document = json!({"task_id":pending,"generation":1,"tree":TREE,"base":REV,"repository":REMOTE,"branch":"candidate",
        "policy":"scarlett-cargo-v1","author_id":OWNER,"worker_id":OWNER,"reviewer_id":format!("ed25519:{}",blake3::hash(key.public_key().as_ref()).to_hex()),"approved":true,"formatted":true,"passed":1,"failed":0,"ignored":0,
        "package":"fixture","toolchain":"stable","expires":seal_at.timestamp()+600,"artifact_id":"artifact","required_tests":["passes"],"clause_evidence":{"contract:matched":if f.clauses {"tested"} else {"model_only"}}});
    let bytes = serde_json::to_vec(&document)?;
    let mut document = document;
    if f.tamper { document["passed"] = json!(900); }
    let verification = f.receipt.then(|| json!({"document":document,"bytes":hex::encode(&bytes),"signature":hex::encode(key.sign(&bytes).as_ref())}));
    let enrollment: String = sqlx::query_scalar("INSERT INTO scarlett_worker_identities (project_id,worker_id,public_key,registered_at_ms)
        VALUES ($1,$2,$3,1) RETURNING enrollment_id::text").bind(f.project).bind(effect).bind(key.public_key().as_ref())
        .fetch_one(pool).await?;
    sqlx::query("INSERT INTO factory_publication_receipts (run_id,pending_start_id,binding_id,org_id,factory_project_id,lease_owner,attempt,claim_generation,remote,target,revision,tree,protected_effect_id,parent,created_at,verifier_enrollment,trial_verification)
        VALUES ($1,$2::uuid,$3,'org',$4,$5,$6,1,$7,$8,$9,$10,$11,$12,$13,$14::uuid,$15)")
        .bind(run).bind(pending).bind(binding).bind(f.project).bind(OWNER).bind(f.attempts).bind(REMOTE).bind(TARGET)
        .bind(COMMIT).bind(TREE).bind(effect).bind(REV).bind(seal_at).bind(enrollment).bind(verification).execute(pool).await?;
    sqlx::query("INSERT INTO scarlett_protected_publication_effects (effect_id,task_id,generation,repository,destination,candidate_branch,expected_previous,tree,candidate_commit,message,author_id,approver_id,outcome,created_at,published_at)
        VALUES ($1,$2,1,$3,$4,'candidate',$5,$6,$7,'message',$8,'reviewer','published',$9,$10)")
        .bind(effect).bind(pending).bind(REMOTE).bind(TARGET).bind(REV).bind(TREE).bind(COMMIT).bind(OWNER).bind(seal_at).bind(finished).execute(pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,org_id,factory_project_id,work_item_id,run_id,role,attempt,at,recorded_at,detail)
        VALUES ($1,'publish','org',$2,$3,$1,'build',$4,$5,$5,$6)")
        .bind(run).bind(f.project).bind(item).bind(i64::from(f.attempts)).bind(finished)
        .bind(json!({"kind":"protected_integration","repository":REMOTE,"branch":"main","commit":COMMIT,"tree":TREE})).execute(pool).await?;
    Ok(())
}

async fn record(pool: &PgPool) -> Result<Report, Error> {
    capture(pool, "org", "trial").await?;
    report(pool, "org", "trial").await
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn manifest_cannot_change_after_start(pool: PgPool) -> Result<(), Error> {
    let mut m = fixture(&pool).await?;
    assert!(freeze(&pool, &m).await.is_err());
    let mut future = m.clone();
    future.trial_id = "next".into();
    future.observation_start = Utc::now() + Duration::hours(1);
    future.observation_end = future.observation_start + Duration::hours(1);
    freeze(&pool, &future).await?;
    assert!(matches!(freeze(&pool, &future).await, Err(Error::Frozen)));
    historical_manifest(&pool, &m).await?;
    m.members[0].weight = 99;
    let update = sqlx::query("UPDATE factory_trial_manifests SET manifest=$1 WHERE trial_id='trial'")
        .bind(sqlx::types::Json(&m)).execute(&pool).await;
    assert_eq!(update.as_ref().err().and_then(sqlx::Error::as_database_error).and_then(|db| db.code()).as_deref(), Some("23514"), "{update:?}");
    assert_eq!(record(&pool).await?.manifest.members[0].weight, 7);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn weighted_outcomes_include_charges_from_unsuccessful_attempts(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed::new("left", 1)).await?;
    integration(&pool, &m, Seed {attempts:2, ..Seed::new("right", 2)}).await?;
    let r = record(&pool).await?;
    assert_eq!((r.baseline.accepted_weight,r.candidate.accepted_weight), (7,7));
    assert_eq!(r.candidate.cost_microusd, Some(2_000_000));
    assert_eq!(r.candidate.outcomes_per_dollar, Some(3.5));
    assert_eq!(r.productivity_ratio, Some(0.5));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn zero_accepted_baseline_is_indeterminate(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed {receipt:false, ..Seed::new("left", 1)}).await?;
    integration(&pool, &m, Seed::new("right", 2)).await?;
    let r = record(&pool).await?;
    assert_eq!(r.baseline.outcomes_per_dollar, Some(0.0));
    assert_eq!(r.candidate.accepted_weight, 7);
    assert_eq!(r.productivity_ratio, None);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn accepted_candidate_with_late_settlement_is_indeterminate(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed::new("left", 1)).await?;
    integration(&pool, &m, Seed::new("right", 2)).await?;
    sqlx::query("UPDATE factory_work_item_funding_tickets SET updated_at=$1
        WHERE factory_project_id='right'").bind(m.observation_end).execute(&pool).await?;
    let r = record(&pool).await?;
    assert_eq!(r.candidate.accepted_weight, 7);
    assert_eq!(r.candidate.cost_microusd, None);
    assert_eq!(r.candidate.elapsed_hours, 4.0);
    assert_eq!(r.productivity_ratio, None);
    assert_eq!(r.measured_speedup, None);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn throughput_spans_queue_and_retry_settlement(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed {attempts:2, hours:2, ..Seed::new("right", 2)}).await?;
    let reconciled_at = m.observation_start + Duration::hours(3);
    sqlx::query("INSERT INTO factory_work_item_funding_reconciliations
        (ticket_id,reserved_microusd,actual_microusd,true_microusd,previous_status,actor,reason,created_at)
        SELECT ticket_id,reserved_microusd,actual_microusd,actual_microusd+500000,'unknown','operator','invoice',$1
        FROM factory_work_item_funding_tickets WHERE factory_project_id='right' AND attempt_ordinal=1")
        .bind(reconciled_at).execute(&pool).await?;
    let r = record(&pool).await?;
    assert_eq!(r.evidence.candidate[0].retries, 1);
    assert_eq!(r.evidence.candidate[0].queued_at, Some(m.observation_start));
    assert_eq!(r.evidence.candidate[0].completed_at, Some(reconciled_at));
    assert_eq!(r.candidate.elapsed_hours, 3.0);
    assert_eq!(r.candidate.integrations_per_hour, 1.0 / 3.0);
    assert_eq!(r.candidate.cost_microusd, Some(2_500_000));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn duplicate_integrations_cannot_inflate_frozen_boundary(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed {hours:1, ..Seed::new("right", 2)}).await?;
    integration(&pool, &m, Seed::new("right", 3)).await?;
    let r = record(&pool).await?;
    assert_eq!(r.candidate.integrations, 1);
    assert_eq!(r.candidate.accepted_weight, 7);
    assert_eq!(r.candidate.cost_microusd, Some(2_000_000));
    assert_eq!(r.evidence.candidate[0].accepted.as_ref().ok_or(Error::Invalid("missing accepted integration"))?.run_id, "run-2");
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn speedup_is_suppressed_when_candidate_misses_a_pinned_clause(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed::new("left", 1)).await?;
    integration(&pool, &m, Seed {hours:1, clauses:false, ..Seed::new("right", 2)}).await?;
    let r = record(&pool).await?;
    assert_eq!(r.baseline.accepted_weight, 7);
    assert_eq!(r.candidate.elapsed_hours, 1.0);
    assert_eq!(r.candidate.unresolved, 1);
    assert_eq!(r.measured_speedup, None);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn missing_receipt_is_refused_and_manual_origin_differs(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed {manual:true, ..Seed::new("left", 1)}).await?;
    integration(&pool, &m, Seed {receipt:false, hours:1, ..Seed::new("right", 2)}).await?;
    integration(&pool, &m, Seed::new("right", 3)).await?;
    sqlx::query("DELETE FROM factory_open_runs").execute(&pool).await?;
    let r = record(&pool).await?;
    assert_eq!(r.baseline.manual, 1);
    assert_eq!(r.candidate.autonomous, 1);
    assert_eq!(r.evidence.candidate[0].accepted.as_ref().ok_or(Error::Invalid("missing accepted integration"))?.run_id, "run-3");
    assert_eq!(r.measured_speedup, None);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn changed_document_is_rejected_and_true_speedup_survives(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed::new("left", 1)).await?;
    integration(&pool, &m, Seed {hours:1, tamper:true, ..Seed::new("right", 2)}).await?;
    integration(&pool, &m, Seed {hours:2, ..Seed::new("right", 3)}).await?;
    let r = record(&pool).await?;
    assert_eq!(r.evidence.candidate[0].accepted.as_ref().ok_or(Error::Invalid("missing accepted integration"))?.run_id, "run-3");
    assert_eq!(r.measured_speedup, Some(1.0));
    assert_eq!(r.productivity_ratio, Some(0.5));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn matched_quality_reports_elapsed_speedup_without_multiplying_diagnostics(pool: PgPool) -> Result<(), Error> {
    let m = fixture(&pool).await?;
    historical_manifest(&pool, &m).await?;
    integration(&pool, &m, Seed::new("left", 1)).await?;
    integration(&pool, &m, Seed {hours:1, amount:250_000, ..Seed::new("right", 2)}).await?;
    let r = record(&pool).await?;
    assert_eq!(r.measured_speedup, Some(2.0));
    assert_eq!(r.productivity_ratio, Some(4.0));
    let index: (String, String) = sqlx::query_as("SELECT run_id,commit_sha FROM factory_trial_accepted_integrations
        WHERE org_id='org' AND trial_id='trial' AND project_id='right'").fetch_one(&pool).await?;
    assert_eq!(index, ("run-2".into(), COMMIT.into()));
    Ok(())
}
