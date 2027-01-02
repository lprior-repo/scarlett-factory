use super::*;
use std::{error::Error as StdError, fs, path::Path, process::Command};
use crate::sandbox::Toolchain;
use scarlett_core::goals::SpecThreshold;

type TestResult = Result<(), Box<dyn StdError>>;

fn git(root: &Path, args: &[&str]) -> Result<String, Box<dyn StdError>> {
    let output = Command::new("git").current_dir(root).args([
        "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
    ]).args(args).output()?;
    if !output.status.success() { return Err("fixture git command failed".into()); }
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

fn benchmark(root: &Path, value: u64, memory: u64) -> std::io::Result<()> {
    let evidence = json!({"latency_ns":20,"peak_memory_bytes":memory,"binary_size_bytes":90});
    let line = format!("performance: {evidence}");
    let source = format!(
        "fn main() {{ println!(\"{{}}\", {outcome:?}); println!(\"{{}}\", {line:?}); }}",
        outcome = format!("outcome: {value}"),
    );
    fs::write(root.join("benches/performance.rs"), source)
}

fn fixture(root: &Path) -> Result<(String, String), Box<dyn StdError>> {
    fs::create_dir(root.join("benches"))?;
    fs::create_dir(root.join("src"))?;
    git(root, &["init", "-q"])?;
    fs::write(root.join("Cargo.toml"), "[package]\nname='performance-fixture'\nversion='0.1.0'\nedition='2021'\n[[bench]]\nname='performance'\nharness=false\n")?;
    fs::write(root.join("Cargo.lock"), "version = 3\n[[package]]\nname = \"performance-fixture\"\nversion = \"0.1.0\"\n")?;
    fs::write(root.join("src/lib.rs"), "")?;
    benchmark(root, 40, 70)?;
    git(root, &["add", "."])?;
    git(root, &["commit", "-qm", "baseline"])?;
    let before = git(root, &["rev-parse", "HEAD"])?;
    benchmark(root, 20, 120)?;
    git(root, &["commit", "-qam", "delivery"])?;
    Ok((before, git(root, &["rev-parse", "HEAD"])?))
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL and a trusted Linux compiler sandbox"]
async fn improved_benchmark_over_memory_budget_is_partial(pool: PgPool) -> TestResult {
    for sql in [include_str!("../../../../migrations/0540-post-merge-checks.sql"),
        include_str!("../../../../migrations/0522-goal-outcome-samples.sql"),
        include_str!("../../../../migrations/0535-outcome-sample-attribution.sql"),
        include_str!("../../../../migrations/0572-station-learning-inputs.sql"),
        include_str!("../../../../migrations/0600-outcome-check-order.sql"),
        include_str!("../../../../migrations/0601-outcome-check-evidence.sql"),
        include_str!("../../../../migrations/0602-outcome-cost.sql"),
        include_str!("../../../../migrations/0603-outcome-verdict.sql"),
        include_str!("../../../../migrations/0604-outcome-link-index.sql"),
        include_str!("../../../../migrations/0563-learning-stations.sql"),
        include_str!("../../../../migrations/0647-quality-escapes.sql"),
        include_str!("../../../../migrations/whole-schema-work-items.sql"),
        include_str!("../../../../migrations/whole-schema-boards.sql"),
        "INSERT INTO factory_work_items(id,org_id,factory_project_id,title,created_at,updated_at) VALUES ('00000000-0000-0000-0000-000000000001','org','p','Delivery',now(),now());
        INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at) VALUES (gen_random_uuid(),'org','p','00000000-0000-0000-0000-000000000001','work','[]','[]','{}','owner',now(),now());
        INSERT INTO board_phases(id,org_id,factory_project_id,board_key,phase_key,position,name,kind) VALUES (gen_random_uuid(),'org','p','work','intake',0,'Intake','work');"] {
        sqlx::raw_sql(sql).execute(&pool).await?;
    }
    let root = tempfile::tempdir()?;
    let source = root.path().join("source");
    fs::create_dir(&source)?;
    let (before, after) = fixture(&source)?;
    git(root.path(), &["clone", "-q", "--bare", "source", "mirror.git"])?;
    let toolchain = Toolchain {
        cargo: std::env::var_os("SCARLETT_CARGO").ok_or("missing sandbox Cargo")?.into(),
        rustc: std::env::var_os("SCARLETT_RUSTC").ok_or("missing sandbox rustc")?.into(),
    };
    let snapshot = outcome_snapshot::snapshot(&root.path().join("mirror.git"), root.path(), &after, Some(&before), toolchain)?;
    let check = benchmark_check(&pool, &after).await?;
    let spec = ExecutableSpec { kind: SpecKind::Benchmark, package: "performance-fixture".into(),
        target: "performance".into(), threshold: SpecThreshold::AtMost(30.0) };
    let goals = scarlett_core::goals::GoalsFile::parse(br#"{"objectives":[],"project_performance_budgets":{"p":{"latency_ns":20,"peak_memory_bytes":100,"binary_size_bytes":100}}}"#)?;
    let input = CheckInput { spec, metadata: json!({"performanceBudget":goals.project_performance_budgets.get("p")}),
        expected_delta: Some(-20.0), budget_met: true };
    let (_stop, signal) = watch::channel(false);
    execute(&pool, &check, &input, &snapshot, signal).await?;
    let (status, result): (String, Value) = sqlx::query_as("SELECT status,result FROM scarlett_post_merge_checks WHERE id=$1")
        .bind(check.id).fetch_one(&pool).await?;
    assert_eq!(status, "failed");
    let effect: (f64,f64,f64,String) = sqlx::query_as("SELECT before_value,after_value,outcome_change,verdict FROM scarlett_post_merge_checks WHERE org_id='org' AND project_id='p' AND id=$1")
        .bind(check.id).fetch_one(&pool).await?;
    assert_eq!(effect,(40.0,20.0,-20.0,"partial".into()));
    assert_eq!(result["specPassed"], true);
    assert_eq!(result["expectedDeltaMet"], true);
    assert_eq!(result["performanceBudgetMet"], false);
    assert_eq!(result["performanceMeasurements"]["peak_memory_bytes"], 120);
    let samples = goals::outcome_samples(&pool, "org", "p", "00000000-0000-0000-0000-000000000001").await?;
    assert_eq!(samples.iter().find(|s| s.commit_id == after).and_then(|s| s.sample.attribution.as_ref()).map(|a| a.verdict), Some("partial"));
    let defect: Value = sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE parent_board_item_id IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(defect["discoveryKind"], "performance_regression");
    assert_eq!(defect["reviewedHeadSha"], after);
    Ok(())
}

async fn benchmark_check(pool: &PgPool, revision: &str) -> sqlx::Result<Check> {
    sqlx::query_as("INSERT INTO scarlett_post_merge_checks (org_id,project_id,run_id,work_item_id,
        objective_id,key_result_id,merge_commit_sha,check_kind,status,lease_token)
        VALUES ('org','p',gen_random_uuid(),'00000000-0000-0000-0000-000000000001','delivery','performance',$1,'benchmark','running',gen_random_uuid())
        RETURNING id,lease_token,run_id,verified_repository,verified_branch,source_repository_id,baseline_revision,
            outcome_input,org_id,project_id,work_item_id,objective_id,key_result_id,merge_commit_sha,check_kind")
        .bind(revision).fetch_one(pool).await
}
