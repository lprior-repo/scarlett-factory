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
