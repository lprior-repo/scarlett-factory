use super::{Holdout, RejectionCode, Result, Verification, reject, report_detailed_rejection, run_cargo};
use crate::{pg::clause_contracts::passing_matrix, sandbox::{JobRequest, JobStatus}};
use crate::run_start::checkout::candidate::EditRules;
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};
use tokio::sync::watch;

#[cfg(test)]
pub(super) async fn check_holdouts(
    v: &Verification, rules: &EditRules, holdouts: &[Holdout], temp: &Path, cancel: &watch::Receiver<bool>,
) -> Result<Vec<Value>> {
    evaluate(v, rules, holdouts, temp, cancel, None, None).await
}

pub(super) async fn evaluate(
    v: &Verification,
    rules: &EditRules,
    holdouts: &[Holdout],
    temp: &Path,
    cancel: &watch::Receiver<bool>,
    recorder: Option<&super::observations::Recorder<'_>>,
    policy: Option<&crate::run_start::checkout::exchange::VerifiedPackage>,
) -> Result<Vec<Value>> {
    let package = v.checkout.join(rules.package_directory());
    let mut evidence = Vec::new();
    for holdout in holdouts {
        let hash = blake3::hash(&holdout.source).to_hex();
        let target = &hash.as_str()[..60];
        let target = format!("ctr_{target}");
        if rules.test_targets().iter().any(|(_, name)| name == &target) {
            return reject(&v.store, RejectionCode::ManifestPolicy);
        }
        let outcome = test_holdout(v, &package, &target, holdout, temp, cancel).await?;
        let passed = outcome.status == JobStatus::Succeeded && outcome.exit_code == Some(0)
            && scarlett_core::verification::complete_harness_runs(&outcome.stdout).is_some();
        let failed_test = outcome.stdout.lines().any(|line| line.starts_with("test ") && line.ends_with(" ... FAILED"));
        if let Some(recorder) = recorder {
            if matches!(outcome.status, JobStatus::TimedOut | JobStatus::ResourceLimit | JobStatus::OutputLimit) {
                recorder.signal("verifier_unavailable", false).await?;
                return reject(&v.store, RejectionCode::VerificationFailed);
            }
            if holdout.clause.starts_with("contract:") {
                recorder.tests(&outcome.stdout, true).await?;
            } else if holdout.clause.starts_with("regression:") {
                recorder.signal(&format!("regression:{hash}"), passed).await?;
            } else if passed || failed_test {
                recorder.private(holdout, passed).await?;
                if !passed && policy.is_some_and(|p| p.can_promote(&holdout.clause)) {
                    recorder.promote(holdout).await?;
                }
            }
        }
        if !passed {
            if holdout.clause.starts_with("regression:") {
                return reject(&v.store, RejectionCode::RequiredTestFailed);
            }
            return Err(holdout_failure(v, holdout));
        }
        let stdout = outcome.stdout;
        if holdout.clause.starts_with("contract:") {
            let clauses = passing_matrix(&holdout.source, &stdout, &v.package)
                .map_err(|_| holdout_failure(v, holdout))?;
            evidence.push(json!({"contract":holdout.clause,"harness":target,"clauses":clauses}));
        }
    }
    Ok(evidence)
}

fn holdout_failure(v: &Verification, holdout: &Holdout) -> Box<dyn std::error::Error> {
    report_detailed_rejection(&v.store, RejectionCode::HoldoutFailed, Some(holdout.clause.clone()))
}

async fn test_holdout(
    v: &Verification,
    package: &Path,
    target: &str,
    holdout: &Holdout,
    temp: &Path,
    cancel: &watch::Receiver<bool>,
) -> Result<crate::sandbox::JobOutcome> {
    let tests = package.join("tests");
    fs::create_dir_all(&tests)?;
    let path = tests.join(format!("{target}.rs"));
    let mut file = fs::File::create_new(&path)?;
    file.write_all(&holdout.source)?;
    let mut permissions = file.metadata()?.permissions();
    permissions.set_readonly(true);
    file.set_permissions(permissions)?;
    drop(file);
    let request = JobRequest::CargoIntegrationTest { package: v.package.clone(), target: target.into() };
    let outcome = run_cargo(v, temp, request, cancel, None).await;
    fs::remove_file(path)?;
    v.check(&v.tree)?;
    outcome
}
