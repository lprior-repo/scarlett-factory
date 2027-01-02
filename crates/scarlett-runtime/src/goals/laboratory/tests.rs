use super::*;
use super::comparison::{analyze,active,Verdict};
use super::protocol::Cache;

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;

fn protocol() -> ResultOf<Protocol> {
    Ok(serde_json::from_value(json!({"kind":"hill","claim":"lower latency","constraint":"retrieval",
        "workload":["case-a","case-b"],"incumbent":"a","intervention":"b","primary":"latency",
        "metric":"lower","guards":{"errors":1},"budget":200,"repeats":2,"noise":1,"rollback":"restore a","evaluator":"gate"}))?)
}

fn run(p:&Protocol,id:Uuid,n:usize) -> ResultOf<Observation> {
    let slot=p.slot(id,n).ok_or("unexpected slot")?;
    Ok(serde_json::from_value(json!({"ordinal":n,"case":slot.case,"arm":slot.arm,"cache":slot.cache,
        "run":Uuid::new_v4(),"hardware":"cpu","model":"baseline","policy":"gate","evidence":format!("record-{n}"),
        "value":if slot.arm=="current" {10} else {5},"guards":{"errors":0},"cost":5,"compilerMs":20,"verificationMs":10,
        "elapsedMs":100,"clauses":1,"defects":0,"holdouts":2,"disagreements":0,"ownerMinutes":0,"guarantees":true}))?)
}

fn complete(p:&Protocol,id:Uuid) -> ResultOf<Vec<Json<Observation>>> {
    let mut records=Vec::new();
    for n in 0..p.slots() {
        let o=run(p,id,n)?;
        p.check_next(id,&records,&o)?;
        records.push(Json(o));
    }
    Ok(records)
}

#[test]
fn paired_win_needs_both_caches_and_protected_work() -> ResultOf<()> {
    let mut p=protocol()?;
    let id=Uuid::new_v4();
    let mut records=complete(&p,id)?;
    let win=analyze(&p,&records)?;
    assert_eq!(win.verdict,Verdict::Confirmed);
    assert_eq!(win.spent,80);
    let decision=win.decision(&p,Decision::Keep,"repeatable gain","owner")?;
    assert_eq!(active(&p,Some(&decision),&[]),"b");
    assert_eq!(active(&p,Some(&decision),&[json!({"decision":"roll_back"})]),"a");
    p.kind=Kind::Tuning;
    assert!(win.decision(&p,Decision::Keep,"development only","owner").is_err());
    p.kind=Kind::Hill;
    for row in records.iter_mut().filter(|o| o.cache==Cache::Warm) { row.value=Some(10.0); }
    let mixed=analyze(&p,&records)?;
    assert_eq!(mixed.verdict,Verdict::Partial);
    assert!(mixed.decision(&p,Decision::Keep,"warm tie","owner").is_err());
    for row in &mut records { row.value=Some(10.0); }
    assert_eq!(analyze(&p,&records)?.verdict,Verdict::Inconclusive);
    Ok(())
}

#[test]
fn failure_budget_and_registration_boundaries_stop_sampling() -> ResultOf<()> {
    let mut p=protocol()?;
    let id=Uuid::new_v4();
    let mut o=run(&p,id,0)?;
    o.guarantees=false;
    let bad=[Json(o)];
    assert_eq!(analyze(&p,&bad)?.verdict,Verdict::Refuted);
    assert!(p.check_next(id,&bad,&run(&p,id,1)?).is_err());
    assert!(p.check_next(id,&[],&run(&p,id,1)?).is_err());
    p.budget=4;
    assert!(p.check_next(id,&[],&run(&p,id,0)?).is_err());
    p.workload=vec!["reused".into(),"reused".into()];
    assert!(p.validate().is_err());
    Ok(())
}

#[test]
fn removal_requires_recorded_reason_and_prefers_simplest_safe_gain() -> ResultOf<()> {
    let mut p=protocol()?;
    p.kind=Kind::Removal;
    p.metric=protocol::Metric::ClausesPerDollar;
    p.budget=500;
    p.trigger=Some(protocol::Trigger::Quarterly);
    assert!(p.validate().is_err());
    p.removal_reason=Some("Review originally caught mislabeled edits".into());
    p.validate()?;
    let mut records=complete(&p,Uuid::new_v4())?;
    assert_eq!(analyze(&p,&records)?.verdict,Verdict::Inconclusive);
    for row in records.iter_mut().filter(|o|o.arm!="current") { row.cost=4; }
    assert_eq!(analyze(&p,&records)?.winner.as_deref(),Some("one_agent"));
    Ok(())
}

#[sqlx::test(migrations=false)]
#[ignore="needs DATABASE_URL"]
async fn scoped_protocol_and_evidence_survive_reopen(pool:PgPool) -> ResultOf<()> {
    sqlx::raw_sql(include_str!("../../../../../migrations/factory-publication-receipts.sql")).execute(&pool).await?;
    let trusted=include_str!("../../../../../migrations/0557-trusted-trial-outcomes.sql");
    let start=trusted.find("CREATE OR REPLACE FUNCTION public.factory_trial_immutable()").ok_or("immutable function absent")?;
    let end=trusted.find("CREATE OR REPLACE TRIGGER factory_trial_manifest_immutable").ok_or("missing trigger")?;
    sqlx::raw_sql(trusted.get(start..end).ok_or("invalid function range")?).execute(&pool).await?;
    for migration in [include_str!("../../../../../migrations/0615-goal-laboratory.sql"),include_str!("../../../../../migrations/0617-study-evidence.sql")] {
        sqlx::raw_sql(migration).execute(&pool).await?;
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let project=Uuid::new_v4();
    let p=protocol()?;
    let first=apply(&pool,None,"org",project,"owner",Action::Register{protocol:Box::new(protocol()?)}).await?;
    let id=Uuid::parse_str(first["id"].as_str().ok_or("no id")?)?;
    assert!(matches!(apply(&pool,None,"org",Uuid::new_v4(),"owner",Action::Inspect{id}).await,Err(Missing)));
    assert!(matches!(apply(&pool,None,"org",project,"owner",Action::Register{protocol:Box::new(protocol()?)}).await,Err(Conflict(_))));
    let attempt=sqlx::query("UPDATE factory_studies SET protocol='{}' WHERE org_id=$1 AND project_id=$2 AND id=$3")
        .bind("org").bind(project.to_string()).bind(id).execute(&pool).await;
    assert!(attempt.is_err());
    for observation in complete(&p,id)? {
        apply(&pool,None,"org",project,"owner",Action::Observe{id,observation:Box::new(observation.0)}).await?;
    }
    apply(&pool,None,"org",project,"owner",Action::Decide{id,decision:Decision::Keep,reason:"paired improvement".into()}).await?;
    let saved=apply(&pool,None,"org",project,"owner",Action::Inspect{id}).await?;
    assert_eq!(saved["active"],"b");
    assert_eq!(saved["decision"]["verdict"],"confirmed");
    let mut live=run(&p,id,0)?;
    live.case="new".into(); live.arm="candidate".into(); live.defects=1;
    let reverted=apply(&pool,None,"org",project,"owner",Action::Recheck{id,observation:Box::new(live)}).await?;
    assert_eq!(reverted["active"],"a");
    assert_eq!(reverted["live"][0]["decision"],"roll_back");
    Ok(())
}
