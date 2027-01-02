use super::{Holdout, Rejected, RejectionCode, Result, holdouts::check_holdouts, tests::signing_fixture};
use std::{fs, path::Path};

#[tokio::test]
#[ignore = "requires the trusted Linux compiler sandbox"]
async fn contract_test_names_from_another_binary_do_not_satisfy_the_locked_clause() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let jobs = tempfile::tempdir()?;
    let mut v = signing_fixture(dir.path())?;
    v.cargo = std::env::var_os("SCARLETT_CARGO").ok_or("missing sandbox Cargo")?.into();
    v.rustc = std::env::var_os("SCARLETT_RUSTC").ok_or("missing sandbox rustc")?.into();
    repository(&v.checkout)?;
    v.base = v.git(&["rev-parse", "HEAD"])?;
    v.tree = v.git(&["write-tree"])?;
    let (_stop, cancel) = tokio::sync::watch::channel(false);
    let rules = v.edit_rules(jobs.path(), &cancel).await?;
    let source = "#[test] fn spec_001_example_value() { assert_eq!(::fixture::value(), 7); }\n#[test] fn spec_001_property_value() { assert!((1..10).contains(&::fixture::value())); }";
    let disabled = source.replace("#[test] fn spec_001_property", "#[cfg(any())] #[test] fn spec_001_property");
    let missing = contract(disabled);
    let error = check_holdouts(&v, &rules, std::slice::from_ref(&missing), jobs.path(), &cancel)
        .await.expect_err("the property test never ran in the locked binary");
    let rejected = error.downcast::<Rejected>()?;
    assert_eq!(rejected.code(), RejectionCode::HoldoutFailed);
    assert_eq!(rejected.detail.as_deref(), Some(missing.clause.as_str()));
    let evidence = check_holdouts(&v, &rules, &[contract(source.into())], jobs.path(), &cancel).await?;
    assert_eq!(evidence[0]["clauses"]["1"], serde_json::json!([
        {"test":"spec_001_example_value","kind":"example","functions":["fixture::value"]},
        {"test":"spec_001_property_value","kind":"property","functions":["fixture::value"]}
    ]));
    let unlinked = contract(source.replace("::fixture::value()", "7"));
    let error = check_holdouts(&v, &rules, &[unlinked], jobs.path(), &cancel).await
        .expect_err("passing tests without production calls do not prove a clause");
    assert_eq!(error.downcast::<Rejected>()?.code(), RejectionCode::HoldoutFailed);
    Ok(())
}

fn contract(source: String) -> Holdout {
    let digest = blake3::hash(source.as_bytes()).to_hex();
    Holdout { clause: format!("contract:{digest}"), source: source.into_bytes() }
}

fn repository(path: &Path) -> Result<()> {
    super::run_git(path, &["init", "-q"])?;
    fs::create_dir(path.join("src"))?;
    fs::create_dir(path.join("tests"))?;
    fs::write(path.join("Cargo.toml"), "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n")?;
    fs::write(path.join("Cargo.lock"), "version = 3\n[[package]]\nname = 'fixture'\nversion = '0.1.0'\n")?;
    fs::write(path.join("src/lib.rs"), "pub fn value() -> u8 { 7 }\n")?;
    fs::write(path.join("tests/other.rs"), "#[test] fn spec_001_property_value() { assert!(fixture::value() > 0); }\n")?;
    super::run_git(path, &["add", "--all"])?;
    super::run_git(path, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "base"])?;
    Ok(())
}
