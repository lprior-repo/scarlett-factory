#[cfg(not(target_os = "linux"))]
use std::io::Read;
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::factory_run_outcome::AttemptIdentity;
use scarlett_runtime::artifacts::rejection::{
    CargoVerificationCommand, RejectionCode, RejectionContext, VerificationRejection,
};
use scarlett_runtime::funding_policy::FundingAuthorization;
use scarlett_runtime::pg::factory_attempt_archive::{
    AttemptRetirement, MovedParentBoundary, RetirementOutcome, retire_moved_parent_attempt,
};
use scarlett_runtime::pg::work_item_funding::AttemptIdentity as FundingAttemptIdentity;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::controller_turn::FailedRepairEvidence;
use scarlett_runtime::turn::sandbox_tool_runner::{RUN_CARGO_CHECK, RUN_CARGO_TEST};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_turn_checkout::{Checkout, PublishError};

pub(super) const READ: &str = "factory_read_file";
pub(super) const APPLY: &str = "factory_apply_patch";
pub(super) const PUBLISH: &str = "factory_publish";
const CANDIDATE_BRANCH_PREFIX: &str = "scarlett/";

pub(super) struct Repository {
    checkout: Checkout,
    pool: PgPool,
    run: String,
    checked_tree: Option<CheckedTree>,
    build_rejection: Option<RejectionCode>,
    published: bool,
    cancel: Arc<AtomicBool>,
    read_only: bool,
    attempt: AttemptIdentity,
    funding_identity: Option<FundingAttemptIdentity>,
    funding_authorization: Option<FundingAuthorization>,
}

#[derive(Debug, PartialEq, Eq)]
struct CheckedTree {
    tree: String,
    result: CheckedResult,
}

struct TrustedPublicationAuthorization {
    tree: String,
    branch: String,
    repository: String,
    protected: Option<scarlett_runtime::run_start::checkout::ProtectedIntegrationAuthorization>,
}

#[derive(Debug, PartialEq, Eq)]
enum CheckedResult {
    Passed { package: String, tests: u64 },
    Failed { package: String, exit_code: i64, stdout_tail: String, stderr_tail: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish<'a> {
    repository: &'a str,
    branch: &'a str,
    tree: &'a str,
    message: &'a str,
}

impl Repository {
    pub(super) fn new(
        checkout: Checkout,
        pool: PgPool,
        run: &str,
        cancel: Arc<AtomicBool>,
        read_only: bool,
        attempt: AttemptIdentity,
        funding_identity: Option<FundingAttemptIdentity>,
        funding_authorization: Option<FundingAuthorization>,
    ) -> Self {
        Self {
            checkout,
            pool,
            run: run.into(),
            checked_tree: None,
            build_rejection: None,
            published: false,
            cancel,
            read_only,
            attempt,
            funding_identity,
            funding_authorization,
        }
    }

    async fn authorize_publication(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
        protected_target: Option<&str>,
        message: &str,
    ) -> Result<TrustedPublicationAuthorization, FactoryError> {
        let protected = if let Some(target) = protected_target {
            Some(
                self.checkout
                    .authorize_protected_integration(
                        tree,
                        target,
                        self.checkout
                            .publish_branch()
                            .ok_or_else(|| FactoryError::new("Missing candidate branch"))?,
                        message,
                        package,
                        passed,
                    )
                    .await
                    .map_err(FactoryError::new)?,
            )
        } else {
            self.checkout
                .require_receipt(
                    tree,
                    self.checkout.publish_branch().ok_or_else(|| FactoryError::new("Missing candidate branch"))?,
                    package,
                    passed,
                )
                .await
                .map_err(FactoryError::new)?;
            None
        };
        let repository = self.checkout.remote_url()
            .ok_or_else(|| FactoryError::new("Missing configured repository URL"))?;
        Ok(TrustedPublicationAuthorization {
            tree: tree.to_owned(),
            branch: branch.to_owned(),
            repository: repository.to_owned(),
            protected,
        })
    }

    async fn retire_moved_parent(
        &self,
        observed_parent: &str,
        tree: &str,
        branch: &str,
        boundary: MovedParentBoundary,
    ) -> Result<RetirementOutcome, FactoryError> {
        let (Some(identity), Some(authorization)) = (
            self.funding_identity.as_ref(),
            self.funding_authorization.as_ref(),
        ) else {
            return Err(FactoryError::new("Moved repository target has no funded retry authorization"));
        };
        if identity.pending_start_id != self.attempt.pending_start_id
            || identity.org_id != self.attempt.org_id
            || identity.factory_project_id != self.attempt.factory_project_id
            || identity.work_item_id != self.attempt.work_item_id
            || identity.attempt_ordinal != self.attempt.attempt_ordinal
            || identity.lease_owner != self.attempt.lease_owner
            || identity.claim_generation != self.attempt.claim_generation
            || identity.parent.as_deref() != Some(self.checkout.observed_parent())
            || authorization.logical_turn_id() != self.attempt.logical_turn_id
            || authorization.org_id() != self.attempt.org_id
            || authorization.project_id() != self.attempt.factory_project_id
            || authorization.work_item_id() != self.attempt.work_item_id
        {
            return Err(FactoryError::new("Moved repository retry identity does not match the active attempt"));
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .ok_or_else(|| FactoryError::new("Could not timestamp moved repository attempt"))?;
        let mut tx = self.pool.begin().await
            .map_err(|_| FactoryError::new("Could not begin moved repository attempt retirement"))?;
        let outcome = retire_moved_parent_attempt(
            &mut tx,
            AttemptRetirement {
                identity: identity.clone(),
                observed_parent: observed_parent.to_owned(),
                provider_funding_scope: authorization.provider_funding_scope().to_owned(),
                logical_turn_id: authorization.logical_turn_id().to_owned(),
                effect_history: json!({
                    "tree": tree,
                    "artifactId": self.checkout.artifact_id(),
                    "branch": branch,
                    "boundary": match boundary {
                        MovedParentBoundary::Seal => "seal",
                        MovedParentBoundary::Deliver => "deliver",
                    },
                }),
                boundary,
                now_ms,
            },
            authorization,
        )
        .await
        .map_err(|_| FactoryError::new("Could not durably retire moved repository attempt"))?;
        tx.commit().await
            .map_err(|_| FactoryError::new("Could not commit moved repository attempt retirement"))?;
        Ok(outcome)
    }

    async fn writable(&self) -> Result<bool, FactoryError> {
        if self.read_only
            || self.published
            || self.cancel.load(Ordering::Relaxed)
            || self.checkout.publish_branch().is_none()
            || !self
                .checkout
                .publication_lease_current()
                .await
                .map_err(|_| FactoryError::new("Cannot verify the durable publication lease"))?
        {
            return Ok(false);
        }
        active_write_binding(&self.pool, &self.run, self.checkout.repository_id(), &self.attempt.binding_id)
            .await
            .map_err(|_| FactoryError::new("Cannot verify the active repository binding"))
    }

    pub(super) async fn schemas(&self, tools: &mut Vec<Value>) -> Result<(), FactoryError> {
        let tool = |name, description, properties: Value| {
            let required = properties
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys())
                .collect::<Vec<_>>();
            json!({"type":"function","function":{"name":name,"description":description,
                "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}})
        };
        tools.push(tool(
            READ,
            "Read a UTF-8 file up to 64 KiB from the checked out repository.",
            json!({"path":{"type":"string"}}),
        ));
        if self.writable().await? {
            tools.push(tool(APPLY,"Apply a unified diff to edit tracked regular files or add new regular files and directories. Deletions, renames, mode changes, symlinks and submodules are refused. Repair a failed unfiltered root run_cargo_test with another diff. After each edit rerun unfiltered run_cargo_test and obtain independent verification for the exact new tree before publishing.",json!({"patch":{"type":"string"}})));
            if self.checkout.publish_branch().is_some_and(is_candidate_branch) {
                tools.push(tool(PUBLISH,"Publish to the configured scarlett/ candidate namespace after the independent verifier's trusted signed receipt is accepted, or integrate to a protected ref only with a separate trusted release-owner authorization.",json!({
                    "repository":{"type":"string","enum":[self.checkout.remote_url()]},
                    "branch":{"type":"string","description":"Configured candidate branch, or main/master/develop/trunk/release/* only with a matching trusted release-owner signature"},
                    "tree":{"type":"string","description":"Tree hash returned by factory_apply_patch"},
                    "message":{"type":"string","description":"Commit message"}
                })));
            }
        }
        Ok(())
    }

    pub(super) fn record_build(
        &mut self,
        name: &str,
        args: &Value,
        result: &Result<Value, FactoryError>,
    ) {
        if matches!(name, RUN_CARGO_TEST | RUN_CARGO_CHECK) {
            self.build_rejection = result
                .as_ref()
                .ok()
                .and_then(|output| self.build_evidence_for_publish(name, args, output).err())
                .filter(|code| *code != RejectionCode::VerificationFailed);
        }
        self.checked_tree = next_checked_tree(
            self.checked_tree.take(),
            self.checkout.applied_tree(),
            name,
            args,
            result,
        );
        if name == RUN_CARGO_TEST && self.build_rejection.is_some()
            && self.checked_tree.as_ref().is_some_and(|tree| tree.publish_evidence().is_some())
        {
            self.checked_tree = None;
        }
    }

    fn build_evidence_for_publish(
        &self,
        name: &str,
        args: &Value,
        output: &Value,
    ) -> Result<u64, RejectionCode> {
        let command = evidence_command(name, args, output)?;
        if !matches!(command, CargoVerificationCommand::UnfilteredTest) {
            return command.count("");
        }
        let stdout = output["stdout"].as_str().ok_or(RejectionCode::VerificationFailed)?;
        let package = args["package"].as_str().ok_or(RejectionCode::VerificationFailed)?;
        let required = self.checkout.required_verification_tests(package)?;
        command.count_with_required(stdout, &required)
    }

    pub(super) fn take_failed_repair(&mut self) -> Option<FailedRepairEvidence> {
        let checked = self.checked_tree.take()?;
        let CheckedResult::Failed { package, exit_code, stdout_tail, stderr_tail } = checked.result else { return None; };
        Some(FailedRepairEvidence { tree: checked.tree, package, exit_code, stdout_tail, stderr_tail })
    }

    pub(super) async fn run(
        &mut self, name: &str, args: &Value, remaining_rounds: usize,
    ) -> Result<Value, FactoryError> {
        let argument = |key: &str| {
            args[key]
                .as_str()
                .filter(|_| args.as_object().is_some_and(|object| object.len() == 1))
                .ok_or_else(|| FactoryError::new(format!("Expected only {key}")))
        };
        if name == READ {
            return read_file(&self.checkout.roots.worktree, argument("path")?);
        }
        if !self.writable().await? {
            return Err(FactoryError::new("No active writable repository binding"));
        }
        if name == PUBLISH {
            let branch = args["branch"].as_str().unwrap_or_default();
            if !is_candidate_branch(branch) && !is_protected_branch(branch) {
                return Err(FactoryError::new(
                    "Protected integration requires explicit authorization from a separate trusted release owner; autonomous workers cannot push protected refs",
                ));
            }
        }
        if name == APPLY {
            if self
                .checked_tree
                .as_ref()
                .is_some_and(|checked| matches!(&checked.result, CheckedResult::Passed { .. }))
            {
                return Err(FactoryError::new(
                    "This checkout already has successful terminal test evidence and cannot be patched again",
                ));
            }
            if self.checkout.applied_tree().is_some()
                && !self
                    .checked_tree
                    .as_ref()
                    .is_some_and(|checked| matches!(&checked.result, CheckedResult::Failed { .. }))
            {
                return Err(FactoryError::new(
                    "An existing tree may be repaired only after a completed failed unfiltered test run",
                ));
            }
            if remaining_rounds == 0 && self.checked_tree.is_some() {
                return Ok(json!({"status":"failed_repair","isError":true,
                    "content":"Repair refused: no model round remains for a full recheck."}));
            }
            let tree = self
                .checkout
                .apply_patch(argument("patch")?)
                .map_err(FactoryError::new)?;
            self.checked_tree = None;
            self.build_rejection = None;
            return Ok(
                json!({"status":"applied","tree":tree,"artifact_id":self.checkout.artifact_id(),"repository":self.checkout.remote_url(),"branch":self.checkout.publish_branch()}),
            );
        }
        if name != PUBLISH {
            return Err(FactoryError::new("Unknown repository operation"));
        }
        let input =
            Publish::deserialize(args).map_err(|error| FactoryError::new(error.to_string()))?;
        let Some((tree, package, passed)) = self
            .checked_tree
            .as_ref()
            .and_then(CheckedTree::publish_evidence)
        else {
            if let (Some(code), Some(tree)) = (self.build_rejection, self.checkout.applied_tree()) {
                let rejection = VerificationRejection::new(code);
                if let Some(lease) = self.checkout.publication_lease() {
                    rejection
                        .record_pg(
                            &lease.pool,
                            RejectionContext {
                                task_id: &lease.task_id,
                                generation: lease.generation,
                                worker_id: &lease.worker_id,
                                tree,
                            },
                        )
                        .await
                        .map_err(|_| FactoryError::new(format!(
                            "{}: {}; could not persist verification rejection",
                            rejection.code(), rejection.message()
                        )))?;
                }
                return Err(FactoryError::new(format!(
                    "{}: {}", rejection.code(), rejection.message()
                )));
            }
            let message = self
                .checked_tree
                .as_ref()
                .and_then(CheckedTree::publish_rejection)
                .unwrap_or_else(|| {
                    "Publishing requires a successful unfiltered test run with positive test evidence".to_owned()
                });
            return Err(FactoryError::new(message));
        };
        if name != PUBLISH || tree != input.tree {
            return Err(FactoryError::new(
                "Only the verified tree may be published",
            ));
        }
        let protected_target = if is_candidate_branch(input.branch) {
            if self.checkout.publish_branch() != Some(input.branch) {
                return Err(FactoryError::new("Only the configured candidate branch may be published"));
            }
            None
        } else if is_protected_branch(input.branch) {
            Some(input.branch)
        } else {
            return Err(FactoryError::new("Invalid publication destination"));
        };
        if self.checkout.remote_url() != Some(input.repository) {
            return Err(FactoryError::new(
                "Only the configured repository destination may be published",
            ));
        }
        if self.published {
            return Err(FactoryError::new(
                "this checkout has already published its approved branch",
            ));
        }
        let authorization = self
            .authorize_publication(tree, input.branch, package, passed, protected_target, input.message)
            .await?;
        let lease_fence = Arc::new(tokio::sync::Mutex::new(
            self.checkout
                .reserve_publication_lease()
                .await
                .map_err(FactoryError::new)?,
        ));
        let repository = &*self;
        let commit = match self.checkout
            .publish(
                    &authorization.tree,
                    &authorization.branch,
                    input.message,
                    &authorization.repository,
                    authorization.protected.as_ref(),
                    || {
                        let lease_fence = Arc::clone(&lease_fence);
                        async move {
                            let binding =
                                tokio::time::timeout(Duration::from_secs(2), repository.writable()).await;
                            let lease_current = tokio::time::timeout(
                                Duration::from_secs(2),
                                async {
                                    let mut lease_fence = lease_fence.lock().await;
                                    repository
                                        .checkout
                                        .refresh_publication_lease(&mut lease_fence)
                                        .await
                                },
                            )
                            .await;
                            matches!(binding, Ok(Ok(true)))
                                && matches!(lease_current, Ok(Ok(true)))
                                && !repository.cancel.load(Ordering::Relaxed)
                        }
                    }
                )
            .await
        {
            Ok(commit) => commit,
            Err(error) => {
                let Some((observed_parent, boundary)) = error.moved_parent() else {
                    tracing::warn!(run = %self.run, branch = %input.branch, reason = %error.message(), "repository publication failed");
                    let rejection = rejected_publication(&error, input.branch)?;
                    self.checked_tree = None;
                    return Ok(rejection);
                };
                drop(lease_fence);
                let outcome = self
                    .retire_moved_parent(observed_parent, input.tree, input.branch, boundary)
                    .await?;
                self.published = true;
                self.checked_tree = None;
                return moved_parent_delivery(outcome);
            }
        };
        self.published = true;
        self.checked_tree = None;
        let publication_kind = if authorization.protected.is_some() {
            "protected_integration"
        } else {
            "candidate_branch"
        };
        let release_owner = authorization
            .protected
            .as_ref()
            .map(|authorization| authorization.approver_id());
        Ok(json!({"status":"published","publication_kind":publication_kind,"repository":authorization.repository,"branch":authorization.branch,"commit":commit,"tree":authorization.tree,"release_owner":release_owner}))
    }
}

impl CheckedTree {

    fn publish_rejection(&self) -> Option<String> {
        let CheckedResult::Failed { package, exit_code, .. } = &self.result else {
            return None;
        };
        Some(format!(
            "The final checked tree {} failed unfiltered tests for package {package} (exit code {exit_code}) and cannot be published.",
            self.tree
        ))
    }

    fn publish_evidence(&self) -> Option<(&str, &str, u64)> {
        match &self.result {
            CheckedResult::Passed { package, tests } => {
                Some((&self.tree, package.as_str(), *tests))
            }
            CheckedResult::Failed { .. } => None,
        }
    }
}

fn next_checked_tree(
    previous: Option<CheckedTree>,
    tree: Option<&str>,
    name: &str,
    args: &Value,
    result: &Result<Value, FactoryError>,
) -> Option<CheckedTree> {
    if name != RUN_CARGO_TEST {
        return previous;
    }
    let current = tree.and_then(|tree| checked_tree(tree, name, args, result));
    match previous {
        Some(prior) if matches!(prior.result, CheckedResult::Passed { .. }) => current.map(|_| prior),
        other => current.or(other),
    }
}

fn checked_tree(
    tree: &str,
    name: &str,
    args: &Value,
    result: &Result<Value, FactoryError>,
) -> Option<CheckedTree> {
    if name != RUN_CARGO_TEST || !args["filter"].is_null() || !args["directory"].is_null() {
        return None;
    }
    let package = args["package"].as_str()?.to_owned();
    let result = result.as_ref().ok()?;
    let result = if let Some(tests) = test_count(name, args, result) {
        CheckedResult::Passed { package, tests }
    } else if result["status"] == "failed" {
        let exit_code = result["exit_code"].as_i64().filter(|code| *code != 0)?;
        CheckedResult::Failed {
            package, exit_code,
            stdout_tail: diagnostic_tail(&result["stdout"]), stderr_tail: diagnostic_tail(&result["stderr"]),
        }
    } else {
        return None;
    };
    Some(CheckedTree {
        tree: tree.to_owned(),
        result,
    })
}

fn diagnostic_tail(output: &Value) -> String {
    const DIAGNOSTIC_BYTES: usize = 4096;
    output.as_str().map_or_else(String::new, |output| {
        output[output.ceil_char_boundary(output.len().saturating_sub(DIAGNOSTIC_BYTES))..].to_owned()
    })
}

// Tool output is an additional signal. An independent operator receipt is mandatory.
fn test_count(name: &str, args: &Value, result: &Value) -> Option<u64> {
    build_evidence(name, args, result).ok()
}

fn build_evidence(name: &str, args: &Value, result: &Value) -> Result<u64, RejectionCode> {
    let command = evidence_command(name, args, result)?;
    command.count(result["stdout"].as_str().ok_or(RejectionCode::VerificationFailed)?)
}

fn evidence_command(
    name: &str,
    args: &Value,
    result: &Value,
) -> Result<CargoVerificationCommand, RejectionCode> {
    let command = match name {
        RUN_CARGO_CHECK => CargoVerificationCommand::Check,
        RUN_CARGO_TEST if !args["filter"].is_null() || !args["directory"].is_null() => {
            CargoVerificationCommand::FilteredTest
        }
        RUN_CARGO_TEST if result["status"] == "succeeded" && result["exit_code"] == 0 => {
            CargoVerificationCommand::UnfilteredTest
        }
        _ => return Err(RejectionCode::VerificationFailed),
    };
    Ok(command)
}

#[test]
fn publication_requires_real_test_counts() {
    let ok = json!({"status":"succeeded","exit_code":0,"stdout":"test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"});
    assert_eq!(test_count(RUN_CARGO_TEST, &json!({}), &ok), Some(1));
    assert_eq!(test_count("run_cargo_check", &json!({}), &ok), None);
    assert_eq!(build_evidence(RUN_CARGO_CHECK, &json!({}), &ok), Err(RejectionCode::CompileOnly));
    assert_eq!(
        build_evidence(RUN_CARGO_TEST, &json!({"filter":"x"}), &ok),
        Err(RejectionCode::TestsFiltered)
    );
    assert_eq!(
        test_count("run_cargo_test", &json!({"filter":"x"}), &ok),
        None
    );
    for (summary, code) in [
        ("0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s", RejectionCode::TestsEmpty),
        ("1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s", RejectionCode::TestsIgnored),
        ("1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s", RejectionCode::TestsFiltered),
    ] {
        let mut result = ok.clone();
        result["stdout"] = json!(format!("test result: ok. {summary}"));
        assert_eq!(test_count(RUN_CARGO_TEST, &json!({}), &result), None);
        assert_eq!(build_evidence(RUN_CARGO_TEST, &json!({}), &result), Err(code));
    }
}

#[cfg(test)]
mod moved_parent_delivery_tests {
    use super::*;

    #[test]
    fn queued_moved_parent_retirement_is_reported_at_delivery_boundary() {
        let result = moved_parent_delivery(RetirementOutcome::Queued {
            successor: FundingAttemptIdentity {
                pending_start_id: "00000000-0000-4000-8000-000000000001".into(),
                org_id: "local".into(),
                factory_project_id: "project".into(),
                work_item_id: "item".into(),
                work_item_generation: 2,
                attempt_ordinal: 2,
                parent: Some("new-parent".into()),
                lease_owner: "worker".into(),
                claim_generation: 3,
            },
            available_at_ms: 42,
        })
        .expect("queued retirement should be delivered");
        assert_eq!(result["status"], "attempt_retired");
        assert_eq!(result["outcome"], "queued");
        assert_eq!(result["available_at_ms"], 42);

        let exhausted = moved_parent_delivery(RetirementOutcome::Exhausted {
            reason: scarlett_runtime::pg::factory_attempt_archive::ExhaustionReason::BudgetExhausted,
        })
        .expect("funding exhaustion is a delivered terminal result");
        assert_eq!(exhausted["status"], "attempt_retired");
        assert_eq!(exhausted["outcome"], "exhausted");
        assert_eq!(exhausted["reason"], "budget-exhausted");
        assert!(moved_parent_delivery(RetirementOutcome::Stale).is_err());
    }
}

fn is_protected_branch(branch: &str) -> bool {
    if branch.is_empty() || branch.contains(':') || branch.starts_with('/') {
        return false;
    }
    matches!(branch, "main" | "master" | "develop" | "trunk")
        || branch.strip_prefix("release/").is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.'))
                && !name.starts_with('/')
                && !name.ends_with('/')
                && !name.contains("..")
                && !name.contains("//")
        })
}

fn is_candidate_branch(branch: &str) -> bool {
    branch.strip_prefix(CANDIDATE_BRANCH_PREFIX).is_some_and(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.'))
            && !name.starts_with('/')
            && !name.ends_with('/')
            && !name.contains("..")
            && !name.contains("//")
    })
}

#[test]
fn protected_branch_validator_rejects_unprotected_and_malformed_targets() {
    for branch in ["main", "master", "develop", "trunk", "release/1.0", "release/stable/1"] {
        assert!(is_protected_branch(branch), "{branch}");
    }
    for branch in ["", "feature/main", "refs/heads/main", "release/", "release/../main", "release//stable", "scarlett/topic"] {
        assert!(!is_protected_branch(branch), "{branch}");
    }
}

#[test]
fn automated_publication_accepts_only_candidate_branches() {
    for branch in ["scarlett/task-42", "scarlett/review/change-1"] {
        assert!(is_candidate_branch(branch), "{branch}");
    }
    for branch in [
        "main",
        "master",
        "release/stable",
        "scarlett",
        "scarlett/",
        "scarlett//task-42",
        "scarlett/../main",
        "scarlett/space branch",
        "refs/heads/scarlett/task-42",
    ] {
        assert!(!is_candidate_branch(branch), "{branch}");
    }
}

fn rejected_publication(error: &PublishError, branch: &str) -> Result<Value, FactoryError> {
    match error {
        PublishError::TargetOccupied => Ok(json!({
            "status": "publish_rejected",
            "reason": "target-occupied",
            "branch": branch,
            "message": error.message(),
        })),
        _ => Err(FactoryError::new(error.message())),
    }
}

fn moved_parent_delivery(outcome: RetirementOutcome) -> Result<Value, FactoryError> {
    match outcome {
        RetirementOutcome::Queued { available_at_ms, .. } => Ok(json!({
            "status": "attempt_retired",
            "outcome": "queued",
            "available_at_ms": available_at_ms,
        })),
        RetirementOutcome::Exhausted { reason } => Ok(json!({
            "status": "attempt_retired",
            "outcome": "exhausted",
            "reason": match reason {
                scarlett_runtime::pg::factory_attempt_archive::ExhaustionReason::GenerationExhausted => "generation-exhausted",
                scarlett_runtime::pg::factory_attempt_archive::ExhaustionReason::BudgetExhausted => "budget-exhausted",
            },
        })),
        RetirementOutcome::Stale => Err(FactoryError::new("Moved repository attempt is no longer current")),
    }
}

#[cfg(test)]
mod checked_tree_tests {
    use super::*;

    #[test]
    fn only_an_occupied_branch_is_reported_back_to_the_agent() -> Result<(), FactoryError> {
        let rejection = rejected_publication(&PublishError::TargetOccupied, "scarlett/work")?;
        assert_eq!(rejection["status"], "publish_rejected");
        assert_eq!(rejection["reason"], "target-occupied");
        assert_eq!(rejection["branch"], "scarlett/work");
        for error in [
            PublishError::PushFailed,
            PublishError::Interrupted,
            PublishError::RemoteProbeFailed,
            PublishError::InactiveBinding,
        ] {
            assert!(rejected_publication(&error, "scarlett/work").is_err(), "{error:?}");
        }
        Ok(())
    }

    #[test]
    fn completed_cargo_failures_are_repairable_but_interrupted_runs_are_not() {
        let build_failure = Ok(json!({"status":"failed","exit_code":101,"stdout":"error: could not compile `workspace`","stderr":""}));
        assert!(checked_tree(
            "tree",
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &build_failure
        )
        .is_some());
        for status in ["timed_out", "cancelled", "output_limit"] {
            let interrupted = Ok(json!({"status":status,"exit_code":null,"stdout":"error: could not compile `workspace`","stderr":""}));
            assert!(checked_tree(
                "tree",
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &interrupted
            )
            .is_none());
        }
    }

    #[test]
    fn failed_test_is_repairable_and_cannot_be_published() {
        let result = Ok(
            json!({"status":"failed","exit_code":101,"stdout":"test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s","stderr":""}),
        );
        let state = next_checked_tree(
            None,
            Some("tree-final"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &result,
        )
        .expect("a completed final failed test must be retained");
        assert_eq!(
            state.publish_rejection().as_deref(),
            Some(
                "The final checked tree tree-final failed unfiltered tests for package workspace (exit code 101) and cannot be published."
            )
        );
        assert!(state.publish_evidence().is_none());
    }

    #[test]
    fn incomplete_attempt_keeps_repairable_failure_until_repair_or_new_result() {
        let failed = Ok(
            json!({"status":"failed","exit_code":101,"stdout":"test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s","stderr":""}),
        );
        let incomplete = Ok(json!({"status":"timed_out","exit_code":null}));
        let state = next_checked_tree(
            None,
            Some("tree-final"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &failed,
        )
        .expect("completed failure is retained as repairable evidence");
        let state = next_checked_tree(
            Some(state),
            Some("tree-final"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &incomplete,
        )
        .expect("incomplete retry cannot erase completed failure evidence");
        assert!(state.publish_evidence().is_none());
    }

    #[test]
    fn failed_test_can_be_replaced_by_a_new_repaired_tree() {
        let failed = Ok(json!({
            "status": "failed",
            "exit_code": 101,
            "stdout": "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"
        }));
        let repaired_pass = Ok(json!({
            "status": "succeeded",
            "exit_code": 0,
            "stdout": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"
        }));
        let failure = next_checked_tree(
            None,
            Some("tree-old"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &failed,
        )
        .expect("failed tree evidence");
        let state = next_checked_tree(
            Some(failure),
            Some("tree-repaired"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &repaired_pass,
        )
        .expect("repaired tree verification");
        assert_eq!(
            state.publish_evidence(),
            Some(("tree-repaired", "workspace", 1))
        );
    }

    #[test]
    fn completed_pass_supersedes_a_repairable_failure_but_stays_terminal() {
        let failed = Ok(json!({
            "status": "failed",
            "exit_code": 101,
            "stdout": "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"
        }));
        let passed = Ok(json!({
            "status": "succeeded",
            "exit_code": 0,
            "stdout": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"
        }));
        let failed_state = next_checked_tree(
            None,
            Some("tree"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &failed,
        )
        .expect("completed failure is recorded");
        let passed_state = next_checked_tree(
            Some(failed_state),
            Some("tree"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &passed,
        )
        .expect("later complete verification updates the tree");
        assert!(matches!(&passed_state.result, CheckedResult::Passed { .. }));
        let later_failure = next_checked_tree(
            Some(passed_state),
            Some("tree"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &failed,
        )
        .expect("successful evidence remains terminal");
        assert!(matches!(&later_failure.result, CheckedResult::Passed { .. }));
    }

    #[test]
    fn passed_tree_allows_publish_evidence_but_is_terminal_for_edits() {
        let passed = Ok(
            json!({"status":"succeeded","exit_code":0,"stdout":"test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
        );
        let state = next_checked_tree(
            None,
            Some("tree-good"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &passed,
        )
        .expect("successful root test should check tree");
        assert_eq!(
            state.publish_evidence(),
            Some(("tree-good", "workspace", 2))
        );
        assert!(
            next_checked_tree(
                Some(state),
                Some("tree-good"),
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &passed
            )
            .is_some()
        );
    }

    #[test]
    fn interrupted_test_never_reports_a_checked_tree() {
        for status in ["timed_out", "cancelled", "output_limit"] {
            let result = Ok(
                json!({"status":status,"exit_code":null,"stdout":"test result: FAILED. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
            );
            assert!(
                checked_tree(
                    "tree",
                    RUN_CARGO_TEST,
                    &json!({"package":"workspace"}),
                    &result
                )
                .is_none(),
                "{status}"
            );
        }
        let passed = Ok(
            json!({"status":"succeeded","exit_code":0,"stdout":"test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"}),
        );
        let previous = next_checked_tree(
            None,
            Some("tree"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &passed,
        )
        .expect("completed success is recorded");
        let interrupted = Ok(json!({"status":"timed_out","exit_code":null}));
        assert!(
            next_checked_tree(
                Some(previous),
                Some("tree"),
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &interrupted
            )
            .is_none()
        );
        let worker_failure = Err(FactoryError::new("worker stopped"));
        assert!(
            checked_tree(
                "tree",
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &worker_failure
            )
            .is_none()
        );
    }
}

async fn active_write_binding(
    pool: &PgPool,
    run: &str,
    repository: Option<&str>,
    binding: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
         SELECT 1 FROM factory_open_runs r
         JOIN factory_run_bindings b ON b.id::text=r.binding_id AND b.org_id=r.org_id
            AND b.factory_project_id=r.factory_project_id AND b.work_item_id=r.work_item_id
            AND b.thread_id=r.thread_id AND b.session_id=r.session_id
         JOIN scarlett_threads t ON t.id=b.thread_id AND t.\"resourceId\"=b.resource_id
         WHERE r.kickoff_id=$1 AND r.org_id='local' AND b.id::text=$3
           AND r.ended_at IS NULL AND r.closed_at IS NULL AND r.role='work' AND b.role='work'
           AND b.status='active' AND b.stop_requested_at IS NULL AND b.resource_id=b.factory_project_id
           AND t.metadata->>'factoryProjectRepositoryId' IS NOT DISTINCT FROM $2::text
           AND ($2 IS NULL OR EXISTS (
             SELECT 1 FROM factory_project_repositories p
             JOIN factory_project_source_control_connections c ON c.id::text=p.connection_id
             WHERE p.id::text=$2 AND c.factory_project_id=b.factory_project_id)))",
    )
    .bind(run)
    .bind(repository)
    .bind(binding)
    .fetch_one(pool)
    .await
}

#[cfg(target_os = "linux")]
fn read_file(root: &Path, path: &str) -> Result<Value, FactoryError> {
    use scarlett_runtime::session_runtime::workspace_fs::{WorkspacePath, read_checkout_file};
    let invalid = || FactoryError::new("Expected a regular repository file up to 64 KiB");
    if Path::new(path).components().any(|part| {
        !matches!(part, Component::Normal(segment) if !segment.eq_ignore_ascii_case(".git"))
    }) {
        return Err(invalid());
    }
    let path_in_checkout = WorkspacePath::parse(path).map_err(|_| invalid())?;
    let bytes = read_checkout_file(root, &path_in_checkout, 65536).map_err(|_| invalid())?;
    let text = String::from_utf8(bytes).map_err(|_| invalid())?;
    if text.contains('\0') {
        return Err(invalid());
    }
    Ok(json!({"path":path,"content":text}))
}

#[cfg(not(target_os = "linux"))]
fn read_file(root: &Path, path: &str) -> Result<Value, FactoryError> {
    let invalid = || FactoryError::new("Expected a regular repository file up to 64 KiB");
    let mut file = root.to_owned();
    for part in Path::new(path).components() {
        let Component::Normal(segment) = part else {
            return Err(invalid());
        };
        if segment.eq_ignore_ascii_case(".git") {
            return Err(invalid());
        }
        file.push(segment);
        if file.is_symlink() {
            return Err(invalid());
        }
    }
    if !file.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    std::fs::File::open(file)
        .map_err(|_| invalid())?
        .take(65537)
        .read_to_string(&mut text)
        .map_err(|_| invalid())?;
    if text.len() > 65536 || text.contains('\0') {
        return Err(invalid());
    }
    Ok(json!({"path":path,"content":text}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn automatic_repository_write_authority_follows_only_the_active_work_binding() -> Result<(), Box<dyn std::error::Error>> {
        let lab = crate::fresh_schema::tests::Lab::open("repository_write_scope").await?
            .ok_or("requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes")?;
        let binding = "7e210000-0000-4000-8000-000000000001";
        sqlx::query(
            "INSERT INTO scarlett_threads (id, \"resourceId\", title, \"createdAt\", \"updatedAt\")
             VALUES ('thread', 'project', 'Work', now(), now())",
        ).execute(&lab.pool).await?;
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'local', 'project', 'card', 'work', 'thread', 'project',
                     'session', 'branch', 'active', now())",
        ).bind(binding).execute(&lab.pool).await?;
        sqlx::query(
            "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id,
                 factory_project_id, work_item_id, session_id, thread_id, branch, created_at)
             VALUES ('run', $1, 'work', 'factory-rule-dispatcher', 'local', 'project', 'card',
                     'session', 'thread', 'branch', now())",
        ).bind(binding).execute(&lab.pool).await?;
        assert!(active_write_binding(&lab.pool, "run", None, binding).await?);
        assert!(!active_write_binding(&lab.pool, "run", None, "another-binding").await?);
        sqlx::query("UPDATE factory_run_bindings SET status = 'revoked', revoked_at = now() WHERE id = $1::uuid")
            .bind(binding).execute(&lab.pool).await?;
        assert!(!active_write_binding(&lab.pool, "run", None, binding).await?);
        lab.finish().await
    }

    #[test]
    fn reading_is_limited_to_small_checkout_files() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        std::fs::create_dir(dir.join(".git"))?;
        std::fs::write(dir.join(".git/config"), "private")?;
        std::fs::write(dir.join("large"), vec![b'x'; 65537])?;
        std::fs::write(dir.join("file"), "visible")?;
        std::os::unix::fs::symlink(".git", dir.join("alias"))?;
        std::os::unix::fs::symlink(dir.join("file"), dir.join("same-file-link"))?;
        assert_eq!(read_file(dir, "file")?["content"], "visible");
        for path in [
            ".git/config",
            "../file",
            "/etc/passwd",
            "alias/config",
            "same-file-link",
            "large",
            "",
        ] {
            assert!(read_file(dir, path).is_err(), "{path}");
        }
        Ok(())
    }
}
