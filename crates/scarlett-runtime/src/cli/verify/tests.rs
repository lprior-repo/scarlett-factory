use super::{
    Keygen, Result, TrustedPolicy, Verification, generate_key, issue_receipt, report_rejection,
    validate_manifest, validate_required_tests, validate_signing_inputs,
};
use crate::artifacts::rejection::{RejectionCode, RejectionHistory, check_required_tests};
use ring::signature::{ED25519, KeyPair, UnparsedPublicKey};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn green_stdout() -> String {
    "running 1 test\n\
     test adds_pair ... ok\n\
     \n\
     test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
        .to_owned()
}

#[test]
fn required_passing_test_is_accepted() {
    assert_eq!(
        check_required_tests(&green_stdout(), &["adds_pair".to_owned()]),
        Ok(())
    );
}

#[test]
fn missing_required_test_is_rejected() -> Result<()> {
    assert_eq!(
        check_required_tests(&green_stdout(), &["other_test".to_owned()]),
        Err(RejectionCode::RequiredTestMissing)
    );
    Ok(())
}

#[test]
fn ignored_required_test_is_rejected() -> Result<()> {
    let stdout = green_stdout().replace("test adds_pair ... ok", "test adds_pair ... ignored");
    assert_eq!(
        check_required_tests(&stdout, &["adds_pair".to_owned()]),
        Err(RejectionCode::RequiredTestIgnored)
    );
    Ok(())
}

#[test]
fn failed_required_test_is_rejected() -> Result<()> {
    let stdout = green_stdout().replace("test adds_pair ... ok", "test adds_pair ... FAILED");
    assert_eq!(
        check_required_tests(&stdout, &["adds_pair".to_owned()]),
        Err(RejectionCode::RequiredTestFailed)
    );
    Ok(())
}

#[test]
fn duplicate_passing_required_test_is_rejected() -> Result<()> {
    let stdout = format!("{}{}", green_stdout(), green_stdout());
    assert_eq!(
        check_required_tests(&stdout, &["adds_pair".to_owned()]),
        Err(RejectionCode::RequiredTestDuplicate)
    );
    Ok(())
}

#[test]
fn empty_required_list_is_a_no_op() -> Result<()> {
    check_required_tests(&green_stdout(), &[])
        .expect("empty required-test list accepts valid test output");
    Ok(())
}

#[test]
fn duplicate_required_names_return_typed_rejection() {
    assert_eq!(
        validate_required_tests(&["a".to_owned(), "a".to_owned()]),
        Err(RejectionCode::RequiredTestDuplicate)
    );
}

#[test]
fn malformed_required_names_return_typed_rejection() {
    assert_eq!(
        validate_required_tests(&[String::new()]),
        Err(RejectionCode::InvalidManifest)
    );
    assert_eq!(
        validate_required_tests(&["has,comma".to_owned()]),
        Err(RejectionCode::InvalidManifest)
    );
    let many: Vec<String> = (0..33).map(|i| format!("test_{i}")).collect();
    assert_eq!(
        validate_required_tests(&many),
        Err(RejectionCode::InvalidManifest)
    );
}

#[test]
fn malformed_policy_is_typed_and_durable_without_input_leakage() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = directory.path().join("store");
    let contents = r#"{"policy":"scarlett-cargo-v1","package":"fixture","required_tests":["secret-test"]} trailing"#;
    let error = validate_manifest(contents, "fixture", &["secret-test".to_owned()])
        .expect_err("malformed manifest must be rejected");
    assert_eq!(error, RejectionCode::InvalidManifest);
    let history = RejectionHistory::open(&store)?;
    let returned_error = report_rejection(&store, error);
    assert!(returned_error.to_string().contains(error.as_str()));
    let records = history.records()?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].code(), error.as_str());
    assert_eq!(records[0].category().as_str(), "verification");
    assert!(!records[0].message().contains("secret-test"));
    Ok(())
}

#[test]
fn required_policy_survives_reordering_and_rejects_missing_or_duplicate_checks() {
    let contents = r#"{"policy":"scarlett-cargo-v1","package":"fixture","required_tests":["first","second"]}"#;
    assert!(validate_manifest(contents, "fixture", &["second".into(), "first".into()]).is_ok());
    assert_eq!(
        validate_manifest(contents, "fixture", &["second".into()]),
        Err(RejectionCode::RequiredTestMissing)
    );
    assert_eq!(
        validate_manifest(contents, "fixture", &["first".into(), "first".into(), "second".into()]),
        Err(RejectionCode::RequiredTestDuplicate)
    );
}

#[test]
fn policy_mismatch_is_typed() {
    let contents = serde_json::to_string(&TrustedPolicy {
        policy: "wrong-policy".into(),
        package: "fixture".into(),
        required_tests: vec!["adds_pair".into()],
    })
    .expect("fixture policy serializes");
    assert_eq!(
        validate_manifest(&contents, "fixture", &["adds_pair".into()]),
        Err(RejectionCode::ManifestPolicy)
    );
}

#[test]
fn unsatisfied_manifest_persists_each_reason_and_issues_no_receipt() -> Result<()> {
    use super::{CargoVerificationCommand::*, certify_test_run};
    let green = green_stdout();
    let filtered = green.replace("0 filtered out", "1 filtered out");
    let empty = green.replace("1 passed", "0 passed");
    let ignored = green
        .replace("adds_pair ... ok", "adds_pair ... ignored, fixture")
        .replace("0 ignored", "1 ignored");
    for (command, stdout, required, code) in [
        (FilteredTest, green.as_str(), "adds_pair", "tests_filtered"),
        (UnfilteredTest, &filtered, "adds_pair", "tests_filtered"),
        (UnfilteredTest, &empty, "adds_pair", "tests_empty"),
        (
            UnfilteredTest,
            &ignored,
            "adds_pair",
            "required_test_ignored",
        ),
        (UnfilteredTest, &green, "not_run", "required_test_missing"),
        (Check, &green, "adds_pair", "compile_only"),
    ] {
        let directory = tempfile::tempdir()?;
        let mut v = signing_fixture(directory.path())?;
        v.require_tests = vec![required.into()];
        let evidence = serde_json::json!({"tree":v.tree});
        let error = certify_test_run(&v, &v.checkout, &v.checkout, command, stdout, evidence)
            .expect_err("unsatisfied evidence must block signing");
        assert!(error.to_string().starts_with(&format!("{code}:")));
        let records = RejectionHistory::open(&v.store)?.records()?;
        assert_eq!(
            records
                .iter()
                .map(|record| record.code())
                .collect::<Vec<_>>(),
            [code]
        );
        assert_eq!(
            fs::read_dir(v.receipt_dir.ok_or("receipt directory")?)?.count(),
            0
        );
    }
    let directory = tempfile::tempdir()?;
    let mut v = signing_fixture(directory.path())?;
    v.require_tests = vec!["adds_pair".into()];
    let evidence = serde_json::json!({"tree":v.tree});
    let accepted = certify_test_run(
        &v,
        &v.checkout,
        &v.checkout,
        UnfilteredTest,
        &green,
        evidence,
    )?;
    assert_eq!(accepted["passed"], 1);
    let receipts = v.receipt_dir.ok_or("receipt directory")?;
    assert!(receipts.join("tree.json").is_file());
    assert!(receipts.join("tree.sig").is_file());
    Ok(())
}

pub(super) fn signing_fixture(directory: &Path) -> Result<Verification> {
    let private_key = directory.join("verifier.pk8");
    let public_key = directory.join("verifier.pub");
    generate_key(Keygen {
        private_key: private_key.clone(),
        public_key,
    })?;
    let metadata = fs::metadata(&private_key)?;
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let checkout = directory.join("checkout");
    let store = directory.join("store");
    let cache = directory.join("cache");
    let receipts = directory.join("receipts");
    for path in [&checkout, &store, &cache, &receipts] {
        fs::create_dir(path)?;
    }
    Ok(Verification {
        checkout,
        base: "base".into(),
        tree: "tree".into(),
        package: "fixture".into(),
        cache,
        store,
        cargo: "/usr/bin/cargo".into(),
        rustc: "/usr/bin/rustc".into(),
        require_tests: Vec::new(),
        editable: Vec::new(),
        signing_key: Some(private_key),
        receipt_dir: Some(receipts),
        task_id: Some("task".into()),
        generation: Some(1),
        worker_id: Some("worker".into()),
        author_id: Some("worker".into()),
        repository: Some("https://example.invalid/repo".into()),
        branch: Some("scarlett/verified".into()),
    })
}

#[test]
fn standalone_receipt_binds_distinct_verifier_to_author_and_signs_exact_bytes() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let source_checkout = directory.path().join("source");
    let temp_root = directory.path().join("temp");
    fs::create_dir(&source_checkout)?;
    fs::create_dir(&temp_root)?;
    let v = signing_fixture(directory.path())?;
    let mut evidence = serde_json::json!({
        "tree":"tree", "base":"base", "artifact_id":"artifact",
        "policy":"scarlett-cargo-v1", "passed":1, "failed":0, "ignored":0,
        "formatted":true
    });
    issue_receipt(&v, &source_checkout, &temp_root, &mut evidence)?;
    let bytes = fs::read(
        v.receipt_dir
            .as_ref()
            .expect("receipt directory")
            .join("tree.json"),
    )?;
    let signature = fs::read(
        v.receipt_dir
            .as_ref()
            .expect("receipt directory")
            .join("tree.sig"),
    )?;
    let key = fs::read(directory.path().join("verifier.pub"))?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&bytes, &signature)
        .map_err(|_| "receipt signature did not verify")?;
    let receipt: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(receipt, evidence);
    assert_eq!(receipt["worker_id"], "worker");
    assert_eq!(receipt["author_id"], "worker");
    assert_ne!(receipt["reviewer_id"], receipt["author_id"]);
    assert_eq!(receipt["task_id"], "task");
    assert_eq!(receipt["generation"], 1);
    Ok(())
}

#[test]
fn keygen_failure_preserves_existing_public_key_and_removes_partial_private_key() -> Result<()>
{
    let directory = tempfile::tempdir()?;
    let private_key = directory.path().join("verifier.pk8");
    let public_key = directory.path().join("verifier.pub");
    fs::write(&public_key, b"operator-owned public key")?;
    let error = generate_key(Keygen {
        private_key: private_key.clone(),
        public_key: public_key.clone(),
    })
    .expect_err("keygen must not overwrite an existing public key");
    let io_error = error
        .downcast_ref::<std::io::Error>()
        .expect("public key creation failure retains its IO error");
    assert_eq!(io_error.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(!private_key.exists());
    assert_eq!(fs::read(public_key)?, b"operator-owned public key");
    Ok(())
}

#[test]
fn signing_binding_requires_complete_nonblank_positive_identity() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut v = signing_fixture(directory.path())?;
    assert!(validate_signing_inputs(&v).is_ok());
    v.generation = Some(0);
    assert!(validate_signing_inputs(&v).is_err());
    v.generation = Some(1);
    v.author_id = Some(" ".into());
    assert!(validate_signing_inputs(&v).is_err());
    v.author_id = Some("worker".into());
    v.branch = None;
    assert!(validate_signing_inputs(&v).is_err());
    Ok(())
}

#[test]
fn receipt_signing_refuses_permissive_key_permissions() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let source_checkout = directory.path().join("source");
    let temp_root = directory.path().join("temp");
    fs::create_dir(&source_checkout)?;
    fs::create_dir(&temp_root)?;
    let v = signing_fixture(directory.path())?;
    fs::set_permissions(
        v.signing_key.as_ref().expect("signing key"),
        fs::Permissions::from_mode(0o644),
    )?;
    let mut evidence = serde_json::json!({"tree":"tree"});
    assert!(issue_receipt(&v, &source_checkout, &temp_root, &mut evidence).is_err());
    assert!(
        !v.receipt_dir
            .as_ref()
            .expect("receipt directory")
            .join("tree.json")
            .exists()
    );
    Ok(())
}

#[test]
fn receipt_rejects_reviewer_identity_equal_to_author() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let source_checkout = directory.path().join("source");
    let temp_root = directory.path().join("temp");
    fs::create_dir(&source_checkout)?;
    fs::create_dir(&temp_root)?;
    let mut v = signing_fixture(directory.path())?;
    let mut key_bytes = fs::read(v.signing_key.as_ref().expect("signing key"))?;
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(&key_bytes).map_err(|error| {
        std::io::Error::other(format!("could not parse verifier signing key: {error}"))
    });
    key_bytes.fill(0);
    let pair = pair?;
    let reviewer_id = format!(
        "ed25519:{}",
        blake3::hash(pair.public_key().as_ref()).to_hex()
    );
    v.worker_id = Some(reviewer_id.clone());
    v.author_id = Some(reviewer_id);
    let mut evidence = serde_json::json!({"tree":"tree"});
    assert!(issue_receipt(&v, &source_checkout, &temp_root, &mut evidence).is_err());
    assert!(
        !v.receipt_dir
            .as_ref()
            .expect("receipt directory")
            .join("tree.json")
            .exists()
    );
    Ok(())
}

#[test]
fn receipt_rejects_author_that_differs_from_worker() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let source_checkout = directory.path().join("source");
    let temp_root = directory.path().join("temp");
    fs::create_dir(&source_checkout)?;
    fs::create_dir(&temp_root)?;
    let mut v = signing_fixture(directory.path())?;
    v.author_id = Some("different-author".into());
    let mut evidence = serde_json::json!({"tree":"tree"});
    assert!(issue_receipt(&v, &source_checkout, &temp_root, &mut evidence).is_err());
    assert!(
        !v.receipt_dir
            .as_ref()
            .expect("receipt directory")
            .join("tree.json")
            .exists()
    );
    Ok(())
}

#[test]
fn valid_policy_requires_each_trusted_test() {
    let contents = serde_json::to_string(&TrustedPolicy {
        policy: "scarlett-cargo-v1".into(),
        package: "fixture".into(),
        required_tests: vec!["adds_pair".into(), "preserves_sign".into()],
    })
    .expect("fixture policy serializes");
    assert_eq!(
        validate_manifest(&contents, "fixture", &["adds_pair".into()]),
        Err(RejectionCode::RequiredTestMissing)
    );
    assert_eq!(
        validate_manifest(
            &contents,
            "fixture",
            &["adds_pair".into(), "preserves_sign".into()]
        ),
        Ok(())
    );
}

#[test]
fn required_test_rejections_have_distinct_codes() {
    let passing = green_stdout();
    assert_eq!(
        check_required_tests(&passing, &["missing".into()]),
        Err(RejectionCode::RequiredTestMissing)
    );
    assert_eq!(
        check_required_tests(
            &passing.replace("test adds_pair ... ok", "test adds_pair ... ignored"),
            &["adds_pair".into()]
        ),
        Err(RejectionCode::RequiredTestIgnored)
    );
    assert_eq!(
        check_required_tests(
            &passing.replace("test adds_pair ... ok", "test adds_pair ... FAILED"),
            &["adds_pair".into()]
        ),
        Err(RejectionCode::RequiredTestFailed)
    );
    assert_eq!(
        check_required_tests(&format!("{passing}{passing}"), &["adds_pair".into()]),
        Err(RejectionCode::RequiredTestDuplicate)
    );
}

#[test]
fn malformed_required_names_are_rejected() {
    assert_eq!(
        validate_required_tests(&["has\nnewline".to_owned()]),
        Err(RejectionCode::InvalidManifest)
    );
    let ok: Vec<String> = (0..32).map(|i| format!("test_{i}")).collect();
    assert!(validate_required_tests(&ok).is_ok());
}

#[tokio::test]
async fn locked_inline_test_requires_an_exact_contract_approval() -> Result<()> {
    use scarlett_core::contract_clauses::{ApprovedTestChange, TestAction};

    let dir = tempfile::tempdir()?;
    let mut verification = signing_fixture(dir.path())?;
    verification.cargo = std::env::var_os("SCARLETT_CARGO").ok_or("missing sandbox Cargo")?.into();
    verification.rustc = std::env::var_os("SCARLETT_RUSTC").ok_or("missing sandbox rustc")?.into();
    let git = |args: &[&str]| super::run_git(&verification.checkout, args);
    git(&["init", "-q"])?;
    fs::create_dir(verification.checkout.join("src"))?;
    fs::write(verification.checkout.join("Cargo.toml"), "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n")?;
    fs::write(verification.checkout.join("Cargo.lock"), "version = 4\n[[package]]\nname = 'fixture'\nversion = '0.1.0'\n")?;
    let file = verification.checkout.join("src/lib.rs");
    fs::write(&file, "#[cfg(test)] mod tests { #[test] fn retains_limit() { assert!(false); } }")?;
    git(&["add", "--all"])?;
    git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base"])?;
    verification.base = verification.git(&["rev-parse", "HEAD"])?;
    let (_stop, cancel) = tokio::sync::watch::channel(false);
    let rules = verification.edit_rules(dir.path(), &cancel).await?;

    fs::write(&file, "#[cfg(test)] mod tests { #[test] fn retains_limit() { assert!(true); } }")?;
    verification.git(&["add", "--all"])?;
    verification.tree = verification.git(&["write-tree"])?;
    let (code, detail) = verification.policy_review(&rules, &[]).expect_err("no contract approved this change");
    assert_eq!(code, RejectionCode::ManifestPolicy);
    let detail = detail.ok_or("missing test-change refusal")?;
    assert!(detail.contains("tests::retains_limit") && detail.contains("new contract version"), "{detail}");

    let mut approval = ApprovedTestChange {
        crate_name: "fixture".into(), target: "other".into(), module_path: "tests".into(),
        name: "retains_limit".into(), action: TestAction::Change,
    };
    assert!(verification.policy_review(&rules, std::slice::from_ref(&approval)).is_err());
    approval.target = "fixture".into();
    assert_eq!(verification.policy_review(&rules, &[approval]), Ok(()));
    Ok(())
}
