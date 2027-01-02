use std::error::Error;
use std::fs;
use std::process::Command;

use serde_json::json;

fn git(repo: &std::path::Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("git").current_dir(repo).args(args).output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[test]
fn versioned_inventory_checks_sources_and_rejects_forged_runs() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    let evidence = tempfile::tempdir()?;
    git(repo.path(), &["init", "-q"])?;
    fs::write(repo.path().join("contract.txt"), "workflow contract\n")?;
    git(repo.path(), &["add", "contract.txt"])?;
    git(repo.path(), &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture"])?;
    let head = git(repo.path(), &["rev-parse", "HEAD"])?;
    let path = evidence.path().join("register.json");
    let mut register = json!({"version":1,"commit":head,"scope":"workflow contracts","tools":[{"name":"nextest","version":"1"}],"requirements":[{"id":"workflow","source":{"path":"contract.txt","line":1},"status":"blocked","evidence":[{"kind":"disconnected","reference":"route"},{"kind":"historical","reference":"old run"},{"kind":"missing","reference":"test"},{"kind":"superseded","reference":"old contract"}],"discrepancies":["no run"]}]});
    let run = || Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .arg("scoped-evidence").arg("--repo").arg(repo.path()).arg("--results").arg(&path).output();
    fs::write(&path, serde_json::to_vec(&register)?)?;
    let output = run()?;
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout)?;
    for item in ["source contract.txt:1", "disconnected: route", "historical: old run", "missing: test", "superseded: old contract"] {
        assert!(stdout.contains(item), "{item}: {stdout}");
    }
    register["requirements"][0]["source"]["path"] = json!("absent.txt");
    fs::write(&path, serde_json::to_vec(&register)?)?;
    assert!(!run()?.status.success());
    register["requirements"][0]["source"]["path"] = json!("contract.txt");
    register["requirements"][0]["status"] = json!("verified_within_scope");
    register["requirements"][0]["discrepancies"] = json!([]);
    register["requirements"][0]["evidence"] = json!([{"kind":"execution","reference":"forged"}]);
    fs::write(&path, serde_json::to_vec(&register)?)?;
    assert!(!run()?.status.success());
    Ok(())
}

#[test]
fn inventory_does_not_treat_declarations_as_authority() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    let evidence = tempfile::tempdir()?;
    git(repo.path(), &["init", "-q"])?;
    git(repo.path(), &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "fixture"])?;
    let head = git(repo.path(), &["rev-parse", "HEAD"])?;
    let path = evidence.path().join("register.json");
    fs::write(&path, serde_json::to_vec(&json!({"commit":head,"scope":"calculation","tools":[{"name":"rustc","version":"1.90"}],"requirements":[{"id":"price","status":"verified_within_scope","evidence":[{"kind":"execution","reference":"forged"}],"discrepancies":[]}]}))?)?;
    let output = Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .arg("scoped-evidence").arg("--repo").arg(repo.path()).arg("--results").arg(&path).output()?;
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout)?;
    assert!(stdout.contains("declared verified_within_scope"));
    assert!(stdout.contains("have not been independently verified"));
    assert!(stdout.contains("do not authorize release"));
    Ok(())
}

#[test]
fn records_scoped_register_without_overwriting_other_versions() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    let evidence = tempfile::tempdir()?;
    git(repo.path(), &["init", "-q"])?;
    git(repo.path(), &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "fixture"])?;
    let head = git(repo.path(), &["rev-parse", "HEAD"])?;
    let input = evidence.path().join("input.json");
    let output = evidence.path().join("records");
    fs::create_dir(&output)?;
    let mut register = json!({"commit":head,"scope":"calculation","tools":[{"name":"rustc","version":"1.90"}],"requirements":[{"id":"price","status":"blocked","evidence":[{"kind":"missing","reference":"service"}],"discrepancies":["service unavailable"]}]});
    let run = || Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .arg("record-scoped-evidence").arg("--repo").arg(repo.path()).arg("--results").arg(&input).arg("--out").arg(&output).output();
    fs::write(&input, serde_json::to_vec(&register)?)?;
    assert!(run()?.status.success());
    assert!(!run()?.status.success());
    register["tools"][0]["version"] = json!("1.91");
    register["requirements"][0]["status"] = json!("verified_within_scope");
    fs::write(&input, serde_json::to_vec(&register)?)?;
    assert!(run()?.status.success());
    let records = fs::read_dir(&output)?.map(|entry| entry.map(|entry| entry.path())).collect::<Result<Vec<_>, _>>()?;
    assert_eq!(records.len(), 2);
    let stored = records.iter().map(|path| -> Result<serde_json::Value, Box<dyn Error>> {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }).collect::<Result<Vec<_>, _>>()?;
    assert!(stored.iter().any(|value| value["requirements"][0]["status"] == "blocked" && value["tools"][0]["version"] == "1.90"));
    assert!(stored.iter().any(|value| value["requirements"][0]["status"] == "verified_within_scope" && value["tools"][0]["version"] == "1.91"));
    Ok(())
}

#[test]
fn model_only_verification_is_rejected_and_missing_counts_are_unavailable() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    let evidence = tempfile::tempdir()?;
    git(repo.path(), &["init", "-q"])?;
    git(repo.path(), &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "fixture"])?;
    let head = git(repo.path(), &["rev-parse", "HEAD"])?;
    let path = evidence.path().join("register.json");
    let mut register = json!({"commit":head,"scope":"calculation","tools":[{"name":"rustc","version":"1.90"}],"requirements":[{"id":"price","status":"verified_within_scope","evidence":[{"kind":"model","reference":"proof"}],"discrepancies":null}]});
    fs::write(&path, serde_json::to_vec(&register)?)?;
    let run = || Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
        .arg("scoped-evidence").arg("--repo").arg(repo.path()).arg("--results").arg(&path).output();
    let rejected = run()?;
    assert!(!rejected.status.success());
    assert!(String::from_utf8(rejected.stderr)?.contains("model alone is not path coverage"));
    register["requirements"][0]["status"] = json!("not_assessed");
    fs::write(&path, serde_json::to_vec(&register)?)?;
    let missing = run()?;
    assert!(missing.status.success());
    assert!(String::from_utf8(missing.stdout)?.contains("open discrepancies: unavailable"));
    register["requirements"][0]["discrepancies"] = json!([]);
    fs::write(&path, serde_json::to_vec(&register)?)?;
    let measured = run()?;
    assert!(measured.status.success());
    assert!(String::from_utf8(measured.stdout)?.contains("open discrepancies: 0"));
    Ok(())
}
