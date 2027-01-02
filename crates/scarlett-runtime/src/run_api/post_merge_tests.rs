use super::*;
use std::path::Path;
use crate::sandbox::Toolchain;
use scarlett_core::goals::SpecThreshold;
use std::{fs, path::PathBuf, process::Command};

async fn notification_schema(pool: &PgPool) -> sqlx::Result<()> {
    for sql in [include_str!("../../../../migrations/0540-post-merge-checks.sql"),
        include_str!("../../../../migrations/0647-quality-escapes.sql"),
        include_str!("../../../../migrations/0563-learning-stations.sql"),
        include_str!("../../../../migrations/0566-station-flow.sql"),
        include_str!("../../../../migrations/0572-station-learning-inputs.sql"),
        include_str!("../../../../migrations/0600-outcome-check-order.sql"),
        include_str!("../../../../migrations/0601-outcome-check-evidence.sql"),
        include_str!("../../../../migrations/0602-outcome-cost.sql"),
        include_str!("../../../../migrations/0603-outcome-verdict.sql"),
        include_str!("../../../../migrations/0604-outcome-link-index.sql"),
        include_str!("../../../../migrations/0573-station-external-work.sql"),
        include_str!("../../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../../migrations/whole-schema-scarlett.sql")] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn outcome_workers_share_lane_capacity_and_only_verified_failure_notifies_owner(pool: PgPool) -> sqlx::Result<()> {
    notification_schema(&pool).await?;
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'org','owner','Work',now(),now())")
        .bind(project).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_threads(id,"resourceId",title,"createdAt","updatedAt",org_id,project_id)
        VALUES ('private-owner','owner','Owner',now(),now(),'org',$1),('not-owner','visitor','Visitor',now(),now(),'org',$1)"#)
        .bind(project).execute(&pool).await?;
    for (ordinal, repo, branch) in [(1,None,None),(2,Some("sample/repo"),Some("trunk"))] {
        sqlx::query("INSERT INTO scarlett_post_merge_checks(org_id,project_id,run_id,merge_commit_sha,check_kind,
            verified_repository,verified_branch,station_lane,created_at) VALUES ('org',$1,gen_random_uuid(),$2,'specification',$3,$4,'work',to_timestamp($5))")
            .bind(project.to_string()).bind(format!("{ordinal:040x}")).bind(repo).bind(branch).bind(f64::from(ordinal)).execute(&pool).await?;
    }
    let (a,b)=tokio::try_join!(claim(&pool),claim(&pool))?;
    let first = a.or(b).ok_or_else(|| sqlx::Error::Protocol("missing outcome claim".into()))?;
    assert!(claim(&pool).await?.is_none());
    settle_test_check(&pool,&first).await?;
    let next = claim(&pool).await?.ok_or_else(|| sqlx::Error::Protocol("station capacity was not released".into()))?;
    settle_test_check(&pool,&next).await?;
    let notices: Vec<(String,String,String)> = sqlx::query_as(r#"SELECT "threadId",priority,payload->>'branch' FROM scarlett_notifications"#).fetch_all(&pool).await?;
    assert_eq!(notices,vec![("private-owner".into(),"high".into(),"trunk".into())]);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn verified_default_branch_failures_create_one_private_owner_thread(pool: PgPool) -> sqlx::Result<()> {
    notification_schema(&pool).await?;
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name) VALUES ($1,'org','owner','Work')")
        .bind(project).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_threads(id,"resourceId",title,"createdAt","updatedAt",org_id,project_id)
        VALUES ('visitor','visitor','Visitor',now(),now(),'org',$1)"#)
        .bind(project).execute(&pool).await?;

    let commits = ["1".repeat(40), "2".repeat(40)];
    for commit in &commits {
        sqlx::query("INSERT INTO scarlett_post_merge_checks(org_id,project_id,run_id,merge_commit_sha,check_kind,
            verified_repository,verified_branch) VALUES ('org',$1,gen_random_uuid(),$2,'specification','sample/repo','trunk')")
            .bind(project.to_string()).bind(commit).execute(&pool).await?;
        let check = claim(&pool).await?.ok_or(sqlx::Error::RowNotFound)?;
        settle_test_check(&pool,&check).await?;
    }
    let threads: Vec<String> = sqlx::query_scalar(r#"SELECT id FROM scarlett_threads
        WHERE org_id='org' AND project_id=$1 AND "resourceId"='owner'"#)
        .bind(project).fetch_all(&pool).await?;
    let [thread] = threads.as_slice() else { return Err(sqlx::Error::Protocol("expected exactly one owner thread".into())); };
    let notices: Vec<(String,String,String,String)> = sqlx::query_as(r#"SELECT "threadId","resourceId",priority,payload->>'commit'
        FROM scarlett_notifications WHERE kind='default_branch_check_failed' ORDER BY payload->>'commit'"#)
        .fetch_all(&pool).await?;
    assert_eq!(notices, commits.map(|commit| (thread.clone(), "owner".into(), "high".into(), commit)));
    Ok(())
}

async fn settle_test_check(pool: &PgPool, check: &Check) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    settle(&mut tx,check,(false,0.0),json!({"passed":false})).await?;
    tx.commit().await?;
    crate::pg::station_external::release(pool,check.lease_token).await
}

fn git(dir:&Path, args:&[&str]) -> Result<String,Box<dyn std::error::Error>> {
    let outcome=Command::new("git").current_dir(dir).args(["-c","user.name=Fixture","-c","user.email=fixture@example.test","-c","commit.gpgsign=false","-c","core.hooksPath=/dev/null"]).args(args).output()?;
    if !outcome.status.success() { return Err("git fixture setup failed".into()) }
    Ok(String::from_utf8(outcome.stdout)?.trim().to_owned())
}

const PARSER: &str = "pub fn decode(bytes: &[u8]) -> Option<u8> { bytes.first().copied() }\n";
const MUTANT: &str = "pub fn decode(_: &[u8]) -> Option<u8> { None }\n";

fn repository(root:&Path) -> Result<(PathBuf,String,String),Box<dyn std::error::Error>> {
    let source=root.join("source");
    for dir in ["src", "benches"] { fs::create_dir_all(source.join(dir))?; }
    git(&source,&["init","-q"])?;
    fs::write(source.join("Cargo.toml"),"[package]\nname='outcome-fixture'\nversion='0.1.0'\nedition='2021'\n[[bench]]\nname='cost'\nharness=false\n")?;
    fs::write(source.join("Cargo.lock"),"version = 3\n[[package]]\nname = 'outcome-fixture'\nversion = '0.1.0'\n")?;
    fs::write(source.join("src/lib.rs"), "mod parser; pub use parser::decode; #[test] fn mutation_guard() { assert_eq!(decode(&[7]), Some(7)); } #[test] fn stability() { assert_eq!(decode(&[7]), Some(7)); }")?;
    fs::write(source.join("src/parser.rs"), PARSER)?;
    fs::write(source.join("benches/cost.rs"), "fn main() { println!(\"outcome: 7\"); }")?;
    git(&source,&["add","."])?; git(&source,&["commit","-qm","baseline"])?;
    let parent=git(&source,&["rev-parse","HEAD"])?;
    fs::write(source.join("src/lib.rs"), "mod parser; pub use parser::decode; #[test] fn mutation_guard() { assert_eq!(decode(&[7]), Some(7)); } #[test] fn stability() { assert_eq!(decode(&[]), Some(7)); }")?;
    fs::write(source.join("benches/cost.rs"), "fn main() { println!(\"outcome: 9\"); }")?;
    git(&source,&["commit","-qam","delivered regression"])?;
    let merged=git(&source,&["rev-parse","HEAD"])?;
    fs::write(source.join("src/lib.rs"), "mod parser; pub use parser::decode; #[test] fn mutation_guard() { assert_eq!(decode(&[7]), Some(7)); } #[test] fn stability() { assert_eq!(decode(&[7]), Some(7)); }")?;
    git(&source,&["commit","-qam","later fix"])?;
    git(root,&["clone","-q","--bare","source","mirror.git"])?;
    Ok((root.join("mirror.git"),parent,merged))
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL and a trusted Linux compiler sandbox"]
async fn one_claim_executes_parent_and_delivered_revision_and_links_regression(pool:PgPool) -> Result<(),Box<dyn std::error::Error>> {
    for sql in [include_str!("../../../../migrations/0540-post-merge-checks.sql"),include_str!("../../../../migrations/0563-learning-stations.sql"),
        include_str!("../../../../migrations/0522-goal-outcome-samples.sql"),include_str!("../../../../migrations/0535-outcome-sample-attribution.sql"),
        include_str!("../../../../migrations/0555-goal-budget-states.sql"),
        include_str!("../../../../migrations/0566-station-flow.sql"),
        include_str!("../../../../migrations/0572-station-learning-inputs.sql"),
        include_str!("../../../../migrations/0600-outcome-check-order.sql"),
        include_str!("../../../../migrations/0601-outcome-check-evidence.sql"),
        include_str!("../../../../migrations/0602-outcome-cost.sql"),
        include_str!("../../../../migrations/0603-outcome-verdict.sql"),
        include_str!("../../../../migrations/0604-outcome-link-index.sql"),
        include_str!("../../../../migrations/0573-station-external-work.sql"),
        include_str!("../../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../../migrations/0585-post-merge-corpus-replay.sql"),
        include_str!("../../../../migrations/0647-quality-escapes.sql"),
        include_str!("../../../../migrations/whole-schema-work-items.sql"),
        include_str!("../../../../migrations/whole-schema-boards.sql"),
        "INSERT INTO factory_work_items(id,org_id,factory_project_id,title,created_at,updated_at) VALUES ('00000000-0000-0000-0000-000000000001','org','p','Delivery',now(),now());
        INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org','p','00000000-0000-0000-0000-000000000001','work','[]','[]','{}','owner',now(),now());
        INSERT INTO board_phases(id,org_id,factory_project_id,board_key,phase_key,position,name,kind) VALUES (gen_random_uuid(),'org','p','work','intake',0,'Intake','work');"] {
        sqlx::raw_sql(sql).execute(&pool).await?;
    }
    let root=tempfile::tempdir()?;
    let (mirror,parent,merged)=repository(root.path())?;
    sqlx::query("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,objective_id,key_result_id,merge_commit_sha,check_kind) VALUES ('org','p',gen_random_uuid(),'00000000-0000-0000-0000-000000000001','reliability','stability',$1,'specification')").bind(&merged).execute(&pool).await?;
    let (a,b)=tokio::try_join!(claim(&pool),claim(&pool))?;
    let check=match (a,b) { (Some(check),None)|(None,Some(check))=>check,_=>return Err("expected one owner".into()) };
    let toolchain=Toolchain { cargo: std::env::var_os("SCARLETT_CARGO").ok_or("missing sandbox Cargo")?.into(), rustc:std::env::var_os("SCARLETT_RUSTC").ok_or("missing sandbox rustc")?.into() };
    let snapshot=outcome_snapshot::snapshot(&mirror,root.path(),&merged,check.baseline_revision.as_deref(),toolchain)?;
    let spec=ExecutableSpec {kind:SpecKind::PropertyTest,package:"outcome-fixture".into(),target:"stability".into(),threshold:SpecThreshold::Pass};
    let (_stop, signal)=watch::channel(false);
    let input = CheckInput { spec, metadata: json!({}), expected_delta: Some(1.0), budget_met: true };
    execute(&pool,&check,&input,&snapshot,signal).await?;
    let (status,item,result):(String,String,Value)=sqlx::query_as("SELECT status,work_item_id,result FROM scarlett_post_merge_checks WHERE id=$1").bind(check.id).fetch_one(&pool).await?;
    assert_eq!((status.as_str(),item.as_str()),("failed","00000000-0000-0000-0000-000000000001"));
    assert_eq!(result["parent"],parent); assert_eq!(result["before"].as_f64(),Some(1.0)); assert_eq!(result["after"].as_f64(),Some(0.0));
    let samples=goals::outcome_samples(&pool,"org","p","00000000-0000-0000-0000-000000000001").await?;
    assert_eq!(samples.iter().find(|s| s.commit_id==merged).and_then(|s| s.sample.attribution.as_ref()).map(|a| a.verdict),Some("refuted"));
    let defects: Vec<String> = sqlx::query_scalar("SELECT metadata->>'discoveryKind' FROM factory_board_items WHERE parent_board_item_id IS NOT NULL").fetch_all(&pool).await?;
    assert_eq!(defects, ["property_failure"]);
    crate::pg::station_external::release(&pool, check.lease_token).await?;
    check_other_outcomes(&pool, &snapshot, &parent, &merged, &item, input.spec).await?;
    Ok(())
}

async fn check_other_outcomes(pool: &PgPool, snapshot: &OutcomeSnapshot, parent: &str, merged: &str, item: &str, spec: ExecutableSpec) -> Result<(), Box<dyn std::error::Error>> {
    let tags = json!({"mutationTest":"mutation_guard", "mutation":{"file":"src/parser.rs","original":PARSER,"replacement":MUTANT}, "benchmarkTarget":"cost", "fuzzReplayTest":"stability"});
    for (kind, status, before, after) in [("mutation", "passed", 1.0, 1.0), ("benchmark", "passed", 7.0, 9.0), ("fuzz_replay", "failed", 1.0, 0.0)] {
        let input = super::super::outcome_queue::checked_input(&spec, &tags, kind, true).ok_or("missing check input")?;
        sqlx::query("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,objective_id,key_result_id,merge_commit_sha,check_kind,outcome_input) VALUES ('org','p',gen_random_uuid(),$1,'reliability','stability',$2,$3,$4)")
            .bind(item).bind(merged).bind(kind).bind(sqlx::types::Json(input)).execute(pool).await?;
        let check = claim(pool).await?.ok_or("missing claim")?;
        let (_stop, signal) = watch::channel(false);
        let input = &check.outcome_input.as_ref().ok_or("missing persisted input")?.0;
        execute(pool, &check, input, snapshot, signal).await?;
        let (actual, evidence): (String, Value) = sqlx::query_as("SELECT status,result FROM scarlett_post_merge_checks WHERE id=$1").bind(check.id).fetch_one(pool).await?;
        assert_eq!(actual, status);
        assert_eq!(evidence["parent"], parent);
        assert_eq!(evidence["before"].as_f64(), Some(before));
        assert_eq!(evidence["after"].as_f64(), Some(after));
        crate::pg::station_external::release(pool, check.lease_token).await?;
    }
    let defects: Vec<String> = sqlx::query_scalar("SELECT metadata->>'discoveryKind' FROM factory_board_items WHERE parent_board_item_id IS NOT NULL ORDER BY metadata->>'discoveryKind'").fetch_all(pool).await?;
    assert_eq!(defects, ["fuzz_crash", "property_failure"]);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn earlier_delivery_blocks_newer_even_when_unavailable_and_timeout_keeps_baseline(pool: PgPool) -> sqlx::Result<()> {
    notification_schema(&pool).await?;
    for (revision,kind) in [("first","benchmark"),("second","specification")] {
        sqlx::query("INSERT INTO scarlett_post_merge_checks(org_id,project_id,run_id,merge_commit_sha,check_kind,
            objective_id,key_result_id,available_at,created_at)
            VALUES ('org','p',gen_random_uuid(),$1,$2,'speed','latency',
                CASE WHEN $1='first' THEN now()+interval '1 day' ELSE now() END,
                CASE WHEN $1='second' THEN now()-interval '1 day' ELSE now() END)")
            .bind(revision).bind(kind).execute(&pool).await?;
    }
    assert!(claim(&pool).await?.is_none());
    sqlx::query("UPDATE scarlett_post_merge_checks SET available_at=now() WHERE org_id='org' AND project_id='p' AND merge_commit_sha='first'").execute(&pool).await?;
    let first = claim(&pool).await?.ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(first.merge_commit_sha,"first");
    sqlx::query("UPDATE scarlett_post_merge_checks SET before_value=7 WHERE org_id='org' AND project_id='p' AND id=$1 AND lease_token=$2")
        .bind(first.id).bind(first.lease_token).execute(&pool).await?;
    let failure = execution_status(&JobStatus::TimedOut).err().ok_or(sqlx::Error::RowNotFound)?;
    finish_error(&pool,&first,&failure).await?;
    finish_error(&pool,&first,&Error::Missing).await?;
    crate::pg::station_external::release(&pool,first.lease_token).await?;
    let saved: (String,String,String,f64,Option<f64>,bool) = sqlx::query_as("SELECT status,failure_reason,verdict,before_value,after_value,settled_at IS NOT NULL
        FROM scarlett_post_merge_checks WHERE org_id='org' AND project_id='p' AND id=$1")
        .bind(first.id).fetch_one(&pool).await?;
    assert_eq!(saved,("failed".into(),"timed_out".into(),"inconclusive".into(),7.0,None,true));
    assert_eq!(claim(&pool).await?.ok_or(sqlx::Error::RowNotFound)?.merge_commit_sha,"second");
    Ok(())
}
