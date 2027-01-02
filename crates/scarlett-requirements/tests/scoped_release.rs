use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn Error>>;

fn git(repo: &Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("git").current_dir(repo).args(args).output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn commit(repo: &Path) -> Result<String, Box<dyn Error>> {
    git(repo, &["add", "."])?;
    git(repo, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture"])?;
    git(repo, &["rev-parse", "HEAD"])
}

fn result(path: &Path, head: &str, outcome: &str) -> TestResult {
    fs::write(path, format!("{{\"type\":\"scarlett-requirements-run\",\"commit\":\"{head}\"}}\n{{\"type\":\"test\",\"event\":\"{outcome}\",\"name\":\"demo::demo$works\"}}\n"))?;
    Ok(())
}

fn run(repo: &Path, results: &Path) -> Result<std::process::Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .arg("scoped-release").arg("scope.json").arg("--repo").arg(repo)
        .arg("--results").arg(results).output()?)
}

#[test]
fn scoped_acceptance_requires_matching_output_passing_checks_and_no_discrepancy() -> TestResult {
    let repo = tempfile::tempdir()?;
    let evidence = tempfile::tempdir()?;
    let path = repo.path();
    fs::create_dir_all(path.join("crates/demo/src"))?;
    fs::write(path.join("crates/demo/src/lib.rs"), "#[test]\nfn works() {}\n")?;
    let mut scope: Value = json!({"name":"pricing","contracts":[{"id":"price","output":"output.json","pointer":"/price","expected":42,"checks":["demo::demo$works"]}],"discrepancies":[]});
    fs::write(path.join("scope.json"), serde_json::to_vec(&scope)?)?;
    fs::write(path.join("output.json"), br#"{"price":42}"#)?;
    git(path, &["init", "-q"])?;
    let mut head = commit(path)?;
    let results = evidence.path().join("run.jsonl");
    result(&results, &head, "ok")?;
    let accepted = run(path, &results)?;
    assert!(accepted.status.success(), "{}", String::from_utf8_lossy(&accepted.stderr));
    assert!(String::from_utf8(accepted.stdout)?.contains("does not authorize the whole system"));
    result(&results, &head, "failed")?;
    assert!(!run(path, &results)?.status.success());
    result(&results, "stale", "ok")?;
    assert!(!run(path, &results)?.status.success());
    scope["discrepancies"] = json!(["unresolved"]);
    fs::write(path.join("scope.json"), serde_json::to_vec(&scope)?)?;
    head = commit(path)?;
    result(&results, &head, "ok")?;
    assert!(!run(path, &results)?.status.success());
    scope["discrepancies"] = json!([]);
    scope["contracts"][0]["expected"] = json!(43);
    fs::write(path.join("scope.json"), serde_json::to_vec(&scope)?)?;
    head = commit(path)?;
    result(&results, &head, "ok")?;
    assert!(!run(path, &results)?.status.success());
    Ok(())
}
