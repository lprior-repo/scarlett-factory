use super::{
    Candidate, CargoVerificationCommand, RejectionCode, Result, Verification,
    certify_test_run, gate, gate_policy::Policy, json, reject, report_detailed_rejection,
};
use crate::artifacts::{VerificationCache, VerificationInputs};
use std::{fs, io::Write, path::Path, process::Command};

#[path = "production_lines.rs"]
mod production_lines;

pub(super) async fn verify_patch(
    mut v: Verification,
    candidate: Candidate<'_>,
    temp: &Path,
    cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<Vec<u8>> {
    let approved = candidate.patch.as_slice();
    let artifact = blake3::hash(approved).to_hex().to_string();
    let source_checkout = v.checkout.canonicalize()?;
    v.check(&v.git(&["rev-parse", "HEAD^{tree}"])?)?;
    let private_checkout = temp.join("checkout");
    let scratch = temp.join("sandbox");
    fs::create_dir(&scratch)?;
    v.clone_private(&private_checkout)?;
    v.checkout = private_checkout;
    let base = v.base.clone();
    v.git(&["checkout", "--detach", &base])?;
    v.check(&v.git(&["rev-parse", "HEAD^{tree}"])?)?;
    let rules = match v.edit_rules(temp, &cancel).await {
        Ok(rules) => rules,
        Err(_) if *cancel.borrow() => return Err("verification was cancelled".into()),
        Err(error) => {
            eprintln!("Could not work out what the candidate may change: {error}");
            return Err(report_detailed_rejection(
                &v.store,
                RejectionCode::ManifestPolicy,
                Some("the packages of the trusted base could not be read, so nothing can be approved; the operator finds the reason in the verifier log".into()),
            ));
        }
    };
    let src = v.checkout.join(rules.package_directory()).join("src");
    let before = candidate.holdouts.iter().any(|h| h.clause.starts_with("contract:"))
        .then(|| production_lines::count(&src)).flatten();
    let patch = temp.join("change.patch");
    let mut file = std::fs::File::create_new(&patch)?;
    file.write_all(approved)?;
    if !approved.ends_with(b"\n") {
        file.write_all(b"\n")?;
    }
    drop(file);
    v.git(&[
        "apply",
        "--index",
        "--whitespace=error",
        "--",
        patch.to_str().ok_or("non-UTF8 path")?,
    ])?;
    if v.git(&["write-tree"])? != v.tree {
        return reject(&v.store, RejectionCode::Tree);
    }
    v.check(&v.tree)?;
    v.policy_review(&rules, &candidate.approved_test_changes)
        .map_err(|(code, detail)| report_detailed_rejection(&v.store, code, detail))?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the verifier runs pinned Git and Cargo binaries itself"
    )]
    let version = Command::new(&v.rustc).arg("-Vv").output()?;
    if !version.status.success() {
        return Err("could not identify compiler".into());
    }
    let toolchain = String::from_utf8(version.stdout)?;
    let toolchain = toolchain.trim();
    #[expect(
        clippy::disallowed_methods,
        reason = "the verifier runs pinned Git and Cargo binaries itself"
    )]
    let cargo_version = Command::new(&v.cargo).arg("-V").output()?;
    if !cargo_version.status.success() {
        return Err("could not identify Cargo version".into());
    }
    let cargo_version = String::from_utf8(cargo_version.stdout)?;
    let cargo_version = cargo_version.trim();
    let required_tests_json = serde_json::Value::Array(
        v.require_tests
            .iter()
            .map(|name| serde_json::Value::String(name.clone()))
            .collect(),
    );
    let mut inputs = vec![
        ("package".into(), v.package.clone()),
        ("artifact".into(), artifact.clone()),
        ("base".into(), v.base.clone()),
        ("cargo".into(), cargo_version.to_owned()),
    ];
    if !v.require_tests.is_empty() {
        inputs.push((
            "required_tests".into(),
            v.require_tests
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ));
    }
    let default_policy = Policy::default();
    let policy = candidate.policy_package.map_or(&default_policy, |p| &p.rust_gate);
    let gate = gate::Runner {
        v: &v, rules: &rules, candidate: &candidate, policy, scratch: &scratch,
        cancel: &cancel, artifact: &artifact, toolchain,
    };
    let digest = gate.fingerprint()?;
    inputs.push(("rust_gate".into(), digest.clone()));
    let inputs = VerificationInputs::new(&v.tree, toolchain, "scarlett-cargo-v1", inputs)?;
    let gate::Evidence { stdout, contract_tests } = gate.run(&digest).await?;
    v.check(&v.tree)?;
    let mut evidence = json!({"tree":v.tree, "base":v.base, "toolchain":toolchain, "policy":"scarlett-cargo-v1",
        "artifact_id":artifact, "package":v.package, "failed":0, "ignored":0, "formatted":true,
        "clause_evidence": candidate.holdouts.iter().map(|holdout| {
            (&holdout.clause, scarlett_types::EvidenceLevel::Tested)
        }).collect::<std::collections::BTreeMap<_, _>>()});
    if let Some(recorder) = &candidate.recorder {
        evidence["gate_input_digest"] = json!(digest);
        evidence["gate_request_id"] = json!(recorder.request.request_id);
    }
    if !contract_tests.is_empty() {
        if let Some(before) = before && let Some(after) = production_lines::count(&src) {
            evidence["economy"] = json!(crate::pg::clause_contracts::trace::LineCounts { before, after });
        }
        for matrix in &contract_tests {
            let clauses = matrix["clauses"].as_object().ok_or("missing contract sensor matrix")?;
            for (number, rows) in clauses {
                let property = rows.as_array().is_some_and(|rows| rows.iter().any(|row| row["kind"] == "property"));
                let level = if property { scarlett_types::EvidenceLevel::PropertyTested } else { scarlett_types::EvidenceLevel::Tested };
                evidence["clause_evidence"][format!("clause:{number}")] = json!(level);
            }
        }
        evidence["contract_tests"] = json!(contract_tests);
    }
    if !v.require_tests.is_empty() {
        evidence["required_tests"] = required_tests_json;
    }
    fs::create_dir_all(&v.cache)?;
    let evidence = certify_test_run(
        &v,
        &source_checkout,
        temp,
        CargoVerificationCommand::UnfilteredTest,
        &stdout,
        evidence,
    )?;
    let bytes = serde_json::to_vec(&evidence)?;
    if let Some(public_key) = candidate.cache_authority
        && let Err(error) = VerificationCache::open_with_trusted_caller_authority(
            &v.cache, public_key,
        )
        .and_then(|cache| {
            cache
                .record_after_verification(&inputs, &bytes, candidate.access)
                .map(|_| ())
        })
    {
        eprintln!("could not update verification evidence cache: {error}");
    }
    Ok(bytes)
}
