use std::error::Error;
use std::fs;
use std::process::Command;

#[test]
#[ignore = "requires the Criterion crate and a benchmark build"]
fn performance_gate_runs_clause_against_saved_baseline_and_enforces_budget() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path();
    fs::create_dir(repo.join("benches"))?;
    fs::write(repo.join("Cargo.toml"), "[package]\nname='budget-fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n[dev-dependencies]\ncriterion='0.5'\n[[bench]]\nname='work'\nharness=false\n")?;
    fs::write(repo.join("benches/work.rs"), "use criterion::{criterion_group, criterion_main, Criterion};\nfn work(c: &mut Criterion) { c.bench_function(\"work\", |b| b.iter(|| std::hint::black_box(7))); }\ncriterion_group!(benches, work); criterion_main!(benches);\n")?;
    let baseline = Command::new("cargo").current_dir(repo)
        .args(["bench", "--bench", "work", "--", "--save-baseline", "reference", "--noplot", "--sample-size", "10", "--warm-up-time", "0.1", "--measurement-time", "0.1"])
        .status()?;
    assert!(baseline.success());
    let sample = repo.join("target/criterion/work/reference/sample.json");
    let original: serde_json::Value = serde_json::from_slice(&fs::read(&sample)?)?;
    let set_baseline = |factor: f64| -> Result<(), Box<dyn Error>> {
        let mut adjusted = original.clone();
        for time in adjusted["times"].as_array_mut().ok_or("missing samples")? {
            *time = serde_json::json!(time.as_f64().ok_or("invalid sample")? * factor);
        }
        fs::write(&sample, serde_json::to_vec(&adjusted)?)?;
        Ok(())
    };
    let config = repo.join("budgets.json");
    let execute = |limit: f64| -> Result<std::process::Output, Box<dyn Error>> {
        fs::write(&config, format!("[{{\"clause\":\"response time\",\"package\":\"budget-fixture\",\"bench\":\"work\",\"filter\":\"work\",\"baseline\":\"reference\",\"sample_dir\":\"work\",\"p50_ns\":{limit},\"p99_ns\":{limit}}}]"))?;
        Ok(Command::new(env!("CARGO_BIN_EXE_scarlett-requirements")).current_dir(repo)
            .args(["performance-budget", "--repo"]).arg(repo).arg("--results").arg(&config).output()?)
    };
    set_baseline(1000000.0)?;
    let success = execute(1e20)?;
    assert!(success.status.success(), "{}", String::from_utf8_lossy(&success.stderr));
    let failure = execute(1e-30)?;
    assert_eq!(failure.status.code(), Some(1), "{}", String::from_utf8_lossy(&failure.stderr));
    assert!(String::from_utf8_lossy(&failure.stdout).contains("response time:"));
    set_baseline(0.000001)?;
    let regression = execute(1e20)?;
    assert_eq!(regression.status.code(), Some(1), "{}", String::from_utf8_lossy(&regression.stderr));
    Ok(())
}
