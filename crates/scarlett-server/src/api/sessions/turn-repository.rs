#[cfg(not(target_os = "linux"))]
use std::io::Read;
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::dispatch_runtime::kickoff_settlement::end_retired_run;
use super::run_outcome::AttemptIdentity;
use scarlett_runtime::artifacts::rejection::{
    CargoVerificationCommand, RejectionCode, RejectionContext, VerificationRejection,
};
use scarlett_runtime::events::{Publish as PublishEvent, Run, record_publish, record_publish_on};
use scarlett_runtime::funding_policy::FundingAuthorization;
use scarlett_runtime::pg::factory_attempt_archive::{
    AttemptArchiveError, AttemptRetirement, MovedParentBoundary, RetirementOutcome,
    retire_moved_parent_attempt,
};
use scarlett_runtime::pg::work_item_funding::{
    AttemptIdentity as FundingAttemptIdentity, FundingError,
};
use scarlett_runtime::run_start::checkout::{
    MAX_COMMIT_MESSAGE_BYTES, check_commit_message, exchange::VerificationFailure,
};
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::controller_turn::FailedRepairEvidence;
use scarlett_runtime::turn::sandbox_tool_runner::{RUN_CARGO_CHECK, RUN_CARGO_TEST};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_turn_checkout::{Checkout, PatchError, PublishError};

pub(super) const READ: &str = "factory_read_file";
pub(super) const APPLY: &str = "factory_apply_patch";
pub(super) const PUBLISH: &str = "factory_publish";
const CANDIDATE_BRANCH_PREFIX: &str = "scarlett/";

pub(super) fn read_schema() -> Value {
    json!({"type":"function","function":{
        "name":READ,"description":"Read a UTF-8 file up to 64 KiB from the checked out repository.",
        "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}
    }})
}

fn tool(name: &str, description: &str, properties: Value) -> Value {
    let required = properties
        .as_object()
        .into_iter()
        .flat_map(|p| p.keys())
        .collect::<Vec<_>>();
    json!({"type":"function","function":{"name":name,"description":description,
        "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}})
}

pub(super) struct Repository {
    checkout: Checkout,
    pool: PgPool,
    run: String,
    checked_tree: Option<CheckedTree>,
    build_rejection: Option<RejectionCode>,
    published: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    read_only: bool,
    attempt: AttemptIdentity,
    funding_identity: Option<FundingAttemptIdentity>,
    funding_authorization: Option<FundingAuthorization>,
    turn_ends: tokio::time::Instant,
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
    Passed {
        package: String,
        tests: u64,
    },
    Failed {
        package: String,
        exit_code: i64,
        stdout_tail: String,
        stderr_tail: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish<'a> {
    repository: &'a str,
    branch: &'a str,
    tree: &'a str,
    message: &'a str,
}

struct PublishDestination<'a> {
    repository: Option<&'a str>,
    branch: Option<&'a str>,
}

impl<'a> PublishDestination<'a> {
    fn new(checkout: &'a Checkout) -> Self {
        Self {
            repository: checkout.remote_url(),
            branch: checkout.publish_branch(),
        }
    }

    fn schema(&self) -> Value {
        tool(
            PUBLISH,
            "Publish to the configured scarlett/ candidate namespace after the independent verifier's trusted signed receipt is accepted, or integrate to a protected ref only with a separate trusted release-owner authorization.",
            json!({
                "repository":{"type":"string","description":"Repository remote URL returned by factory_apply_patch"},
                "branch":{"type":"string","description":"Candidate branch returned by factory_apply_patch. main/master/develop/trunk/release/* only with a matching trusted release-owner signature"},
                "tree":{"type":"string","description":"Tree hash returned by factory_apply_patch"},
                "message":{"type":"string","description":format!("Commit message, at most {MAX_COMMIT_MESSAGE_BYTES} bytes")}
            }),
        )
    }

    fn validate<'b>(
        &self,
        repository: &'b str,
        branch: &'b str,
    ) -> Result<Option<&'b str>, String> {
        let protected_target = if is_candidate_branch(branch) {
            if self.branch != Some(branch) {
                return Err(format!(
                    "Only the configured candidate branch {} may be published",
                    self.branch.unwrap_or("(none)")
                ));
            }
            None
        } else if is_protected_branch(branch) {
            Some(branch)
        } else {
            return Err("Invalid publication destination".to_owned());
        };
        if self.repository != Some(repository) {
            return Err("Only the configured repository destination may be published".to_owned());
        }
        Ok(protected_target)
    }
}

#[cfg(not(test))]
const ACTIVE_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
const ACTIVE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

impl Repository {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        checkout: Checkout,
        pool: PgPool,
        run: &str,
        cancel: Arc<AtomicBool>,
        read_only: bool,
        attempt: AttemptIdentity,
        funding_identity: Option<FundingAttemptIdentity>,
        funding_authorization: Option<FundingAuthorization>,
        turn_ends: tokio::time::Instant,
    ) -> Self {
        Self {
            checkout,
            pool,
            run: run.into(),
            checked_tree: None,
            build_rejection: None,
            published: Arc::default(),
            cancel,
            read_only,
            attempt,
            funding_identity,
            funding_authorization,
            turn_ends,
        }
    }

    pub(super) fn checkout(&self) -> &Checkout {
        &self.checkout
    }

    pub(super) async fn claim_patch_gate(&self) -> Result<uuid::Uuid, FactoryError> {
        let attempt = &self.attempt;
        scarlett_runtime::pg::station_external::claim_patch_gate(
            &self.pool, &attempt.org_id, &attempt.factory_project_id, &attempt.work_item_id, &attempt.run_id,
        ).await.map_err(|error| FactoryError::new(error.to_string()))?
            .ok_or_else(|| FactoryError::new("Gate station full or main is red for this area. Retry after recovery."))
    }

    pub(super) async fn finish_patch_gate(&self, token: uuid::Uuid, started: chrono::DateTime<chrono::Utc>, output: &Value) -> Result<(), FactoryError> {
        let passed = output["status"] == "succeeded" && output["exit_code"] == 0 && output["isError"] != true;
        scarlett_runtime::pg::station_external::finish_patch_gate(
            &self.pool, &self.attempt.org_id, &self.attempt.factory_project_id, token, started, passed,
        ).await.map_err(|_| FactoryError::new("Could not record the implementation gate result"))
    }

    pub(super) async fn release_patch_gate(&self, token: uuid::Uuid) {
        if let Err(error) = scarlett_runtime::pg::station_external::release(&self.pool, token).await {
            tracing::warn!(%error, "Could not release the implementation gate station");
        }
    }

    pub(super) fn gate_package(&self, args: &Value) -> Result<String, FactoryError> {
        if let Some(package) = args.get("package").and_then(Value::as_str) {
            if !package.is_empty() && package.len() <= 128 {
                self.checkout.required_verification_tests(package)
                    .map_err(|code| FactoryError::new(code.safe_message()))?;
                return Ok(package.to_owned());
            }
            return Err(FactoryError::new("Invalid gate package"));
        }
        let manifest = std::fs::read_to_string(self.checkout.roots.worktree.join("Cargo.toml"))
            .map_err(|_| FactoryError::new("Gate package must be specified"))?;
        if manifest.len() > 1024 * 1024 {
            return Err(FactoryError::new("Gate manifest is too large"));
        }
        let manifest: toml::Value = toml::from_str(&manifest)
            .map_err(|_| FactoryError::new("Gate manifest is invalid"))?;
        manifest.get("package").and_then(|p| p.get("name")).and_then(toml::Value::as_str)
            .filter(|name| !name.is_empty() && name.len() <= 128)
            .map(str::to_owned)
            .ok_or_else(|| FactoryError::new("Gate package must be specified"))
    }

    /// Set once this attempt has published, or was retired while publishing.
    pub(super) fn published(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.published)
    }

    /// The push has already happened, so a failed write is logged and never
    /// reported to the agent as a failed publish.
    async fn record_published(
        &self,
        kind: &str,
        authorization: &TrustedPublicationAuthorization,
        commit: &str,
    ) {
        let run = Run {
            run_id: &self.attempt.run_id,
            org_id: &self.attempt.org_id,
            factory_project_id: &self.attempt.factory_project_id,
            work_item_id: &self.attempt.work_item_id,
            role: &self.attempt.role,
            attempt: self.attempt.attempt_ordinal,
        };
        let publish = PublishEvent {
            kind,
            repository: &authorization.repository,
            branch: &authorization.branch,
            commit,
            tree: &authorization.tree,
        };
        let at_ms = chrono::Utc::now().timestamp_millis();
        if let Some(protected) = &authorization.protected {
            let delivery = scarlett_runtime::run_api::outcome_queue::Delivery {
                org: run.org_id, project: run.factory_project_id, revision: commit,
                baseline: Some(protected.expected_head()), repository_id: self.checkout.repository_id(),
                repository: Some(&authorization.repository), branch: Some(&authorization.branch),
            };
            let result = async {
                let mut tx = self.pool.begin().await?;
                delivery.enqueue_protected(&mut tx, run.run_id, run.work_item_id).await?;
                record_publish_on(&mut *tx, &run, at_ms, &publish).await?;
                tx.commit().await?;
                Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
            }.await;
            if let Err(error) = result {
                tracing::error!(run = %self.run, %commit, %error, "protected publication and outcome checks were not recorded");
            }
        } else if let Err(error) = record_publish(&self.pool, &run, at_ms, &publish).await {
            tracing::error!(run = %self.run, %commit, reason = ?error, "a verified publish was not recorded and will count as unpublished");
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
                    self.checkout
                        .publish_branch()
                        .ok_or_else(|| FactoryError::new("Missing candidate branch"))?,
                    package,
                    passed,
                )
                .await
                .map_err(FactoryError::new)?;
            None
        };
        let repository = self
            .checkout
            .remote_url()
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
            return Err(FactoryError::new(
                "Moved repository target has no funded retry authorization",
            ));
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
            return Err(FactoryError::new(
                "Moved repository retry identity does not match the active attempt",
            ));
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .ok_or_else(|| FactoryError::new("Could not timestamp moved repository attempt"))?;
        let mut tx = self.pool.begin().await.map_err(|_| {
            FactoryError::new("Could not begin moved repository attempt retirement")
        })?;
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
        .map_err(|error| {
            let (reason, sqlstate) = match &error {
                AttemptArchiveError::Funding(FundingError::UnresolvedCalls) => (
                    "a provider call of this attempt has no settled charge",
                    None,
                ),
                AttemptArchiveError::Database(error)
                | AttemptArchiveError::Funding(FundingError::Database(error)) => (
                    "database",
                    error
                        .as_database_error()
                        .and_then(|database| database.code()),
                ),
                _ => ("the attempt or its policy no longer match", None),
            };
            tracing::warn!(
                pending_start_id = %self.attempt.pending_start_id,
                reason,
                sqlstate = sqlstate.as_deref(),
                "Attempt whose repository parent moved was not retired"
            );
            FactoryError::new("Could not durably retire moved repository attempt")
        })?;
        if outcome != RetirementOutcome::Stale {
            end_retired_run(&mut tx, &self.attempt, now_ms)
                .await
                .map_err(|_| {
                    FactoryError::new("Could not end the run of a moved repository attempt")
                })?;
        }
        tx.commit().await.map_err(|_| {
            FactoryError::new("Could not commit moved repository attempt retirement")
        })?;
        Ok(outcome)
    }

    async fn writable(&self) -> Result<bool, FactoryError> {
        if self.read_only
            || self.published.load(Ordering::Relaxed)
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
        active_write_binding(
            &self.pool,
            &self.run,
            self.checkout.repository_id(),
            &self.attempt.binding_id,
            &self.attempt.org_id,
            &self.attempt.factory_project_id,
        )
        .await
        .map_err(|_| FactoryError::new("Cannot verify the active repository binding"))
    }

    pub(super) async fn schemas(&self, tools: &mut Vec<Value>) -> Result<(), FactoryError> {
        tools.push(read_schema());
        if self.writable().await? {
            tools.push(tool(APPLY,"Apply a patch and run the unfiltered gate for the specified package. Independent verification is still required before publication.",json!({"patch":{"type":"string"},"package":{"type":"string","description":"Package whose locked tests must run"}})));
            if self
                .checkout
                .publish_branch()
                .filter(|branch| is_candidate_branch(branch))
                .is_some()
            {
                tools.push(PublishDestination::new(&self.checkout).schema());
            }
        }
        Ok(())
    }

    pub(super) fn record_build(
        &mut self,
        name: &str,
        args: &Value,
        result: &Result<Value, FactoryError>,
    ) -> bool {
        let repeated = repeated_failure(self.checked_tree.as_ref(), self.checkout.applied_tree(), name, args, result);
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
        if name == RUN_CARGO_TEST
            && self.build_rejection.is_some()
            && self
                .checked_tree
                .as_ref()
                .is_some_and(|tree| tree.publish_evidence().is_some())
        {
            self.checked_tree = None;
        }
        repeated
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
        let stdout = output["stdout"]
            .as_str()
            .ok_or(RejectionCode::VerificationFailed)?;
        let package = args["package"]
            .as_str()
            .ok_or(RejectionCode::VerificationFailed)?;
        let required = self.checkout.required_verification_tests(package)?;
        command.count_with_required(stdout, &required)
    }

    pub(super) fn visible_test_gate(&self, name: &str, args: &Value, result: &mut Value) {
        if name != RUN_CARGO_TEST {
            return;
        }
        let Some(package) = args["package"].as_str() else {
            return;
        };
        match self.checkout.required_verification_tests(package) {
            Ok(required) => {
                let gate = self.build_evidence_for_publish(name, args, result);
                result["locked_test_gate"] = match gate {
                    Ok(count) => json!({"required_tests":required,"status":"passed","passed":count}),
                    Err(code) => json!({"required_tests":required,"status":"rejected","code":code.as_str(),"message":code.safe_message()}),
                };
            }
            Err(code) => {
                result["locked_test_gate"] = json!({"status":"unavailable","code":code.as_str(),"message":code.safe_message()});
            }
        }
    }

    pub(super) fn take_failed_repair(&mut self) -> Option<FailedRepairEvidence> {
        let checked = self.checked_tree.take()?;
        let CheckedResult::Failed {
            package,
            exit_code,
            stdout_tail,
            stderr_tail,
        } = checked.result
        else {
            return None;
        };
        Some(FailedRepairEvidence {
            tree: checked.tree,
            package,
            exit_code,
            stdout_tail,
            stderr_tail,
        })
    }

    pub(super) async fn run(
        &mut self,
        name: &str,
        args: &Value,
        remaining_rounds: usize,
    ) -> Result<Value, FactoryError> {
        let argument = |key: &str| {
            args[key]
                .as_str()
                .filter(|_| args.as_object().is_some_and(|object| object.keys().all(|field| field == key || (name == APPLY && field == "package"))))
                .ok_or_else(|| FactoryError::new(format!("Expected {key}")))
        };
        if name == READ {
            return Ok(argument("path")
                .and_then(|path| read_file(&self.checkout.roots.worktree, path))
                .unwrap_or_else(|error| refused(&error)));
        }
        if self.published.load(Ordering::Relaxed) {
            return Ok(refused(
                &"This checkout has already published its approved branch and cannot change again",
            ));
        }
        if !self.writable().await? {
            return Err(FactoryError::new("No active writable repository binding"));
        }
        if name == PUBLISH {
            let branch = args["branch"].as_str().unwrap_or_default();
            if !is_candidate_branch(branch) && !is_protected_branch(branch) {
                return Ok(refused(&format!(
                    "Protected integration requires explicit authorization from a separate trusted release owner; autonomous workers cannot push protected refs. Publish to the configured candidate branch {}",
                    self.checkout.publish_branch().unwrap_or("(none)")
                )));
            }
        }
        if name == APPLY {
            if self
                .checked_tree
                .as_ref()
                .is_some_and(|checked| matches!(&checked.result, CheckedResult::Passed { .. }))
            {
                return Ok(refused(
                    &"This checkout already has successful terminal test evidence and cannot be patched again",
                ));
            }
            if remaining_rounds == 0 && self.checked_tree.is_some() {
                return Ok(json!({"status":"failed_repair","isError":true,
                    "content":"Repair refused: no model round remains for a full recheck."}));
            }
            let patch = match argument("patch") {
                Ok(patch) => patch,
                Err(error) => return Ok(refused(&error)),
            };
            let tree = match self
                .checkout
                .apply_patch(patch, Some(self.cancel.clone()))
                .await
            {
                Ok(tree) => tree,
                Err(PatchError::Rejected(reason)) => return Ok(refused(&reason)),
                Err(PatchError::Failed(error)) => return Err(FactoryError::new(error)),
            };
            self.checked_tree = None;
            self.build_rejection = None;
            return Ok(
                json!({"status":"applied","tree":tree,"artifact_id":self.checkout.artifact_id(),"repository":self.checkout.remote_url(),"branch":self.checkout.publish_branch()}),
            );
        }
        if name != PUBLISH {
            return Ok(refused(&"Unknown repository operation"));
        }
        let input = match Publish::deserialize(args) {
            Ok(input) => input,
            Err(error) => return Ok(refused(&error)),
        };
        if let Err(error) = check_commit_message(input.message) {
            return Ok(refused(&error));
        }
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
                        .map_err(|_| {
                            FactoryError::new(format!(
                                "{}: {}; could not persist verification rejection",
                                rejection.code(),
                                rejection.message()
                            ))
                        })?;
                }
                return Ok(refused(&format!(
                    "{}: {}",
                    rejection.code(),
                    rejection.message()
                )));
            }
            let message = self
                .checked_tree
                .as_ref()
                .and_then(CheckedTree::publish_rejection)
                .unwrap_or_else(|| {
                    "Publishing requires a successful unfiltered test run with positive test evidence".to_owned()
                });
            return Ok(refused(&message));
        };
        if tree != input.tree {
            return Ok(refused(&format!(
                "Only the verified tree {tree} may be published"
            )));
        }
        let protected_target = match PublishDestination::new(&self.checkout)
            .validate(input.repository, input.branch)
        {
            Ok(target) => target,
            Err(reason) => return Ok(refused(&reason)),
        };
        match self
            .checkout
            .await_independent_receipt(
                tree,
                self.checkout
                    .publish_branch()
                    .ok_or_else(|| FactoryError::new("Missing candidate branch"))?,
                package,
                passed,
                self.turn_ends,
                || async {
                    matches!(
                        tokio::time::timeout(ACTIVE_CHECK_TIMEOUT, self.writable()).await,
                        Ok(Ok(true))
                    )
                },
            )
            .await
        {
            Ok(()) => {}
            Err(error @ VerificationFailure::Holdout(_)) => {
                self.checked_tree = None;
                return Ok(refused(&error));
            }
            Err(error) => return Err(FactoryError::new(error.to_string())),
        }
        let authorization = self
            .authorize_publication(
                tree,
                input.branch,
                package,
                passed,
                protected_target,
                input.message,
            )
            .await?;
        let lease_fence = Arc::new(tokio::sync::Mutex::new(
            self.checkout
                .reserve_publication_lease()
                .await
                .map_err(FactoryError::new)?,
        ));
        let repository = &*self;
        let seal_attempt = self.attempt.clone();
        let seal_pool = self.pool.clone();
        let commit = match self
            .checkout
            .publish(
                &authorization.tree,
                &authorization.branch,
                package,
                passed,
                input.message,
                &authorization.repository,
                authorization.protected.as_ref(),
                || {
                    let lease_fence = Arc::clone(&lease_fence);
                    async move {
                        let binding =
                            tokio::time::timeout(ACTIVE_CHECK_TIMEOUT, repository.writable()).await;
                        let lease_current = tokio::time::timeout(ACTIVE_CHECK_TIMEOUT, async {
                            let mut lease_fence = lease_fence.lock().await;
                            repository
                                .checkout
                                .refresh_publication_lease(&mut lease_fence)
                                .await
                        })
                        .await;
                        matches!(binding, Ok(Ok(true)))
                            && matches!(lease_current, Ok(Ok(true)))
                            && !repository.cancel.load(Ordering::Relaxed)
                    }
                },
                move |sealed| async move {
                    super::publication_receipt::seal(
                        &seal_pool,
                        &seal_attempt,
                        &sealed,
                    )
                    .await
                    .map_err(|_| PublishError::SealStorage)
                },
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
                self.published.store(true, Ordering::Relaxed);
                self.checked_tree = None;
                return moved_parent_delivery(outcome);
            }
        };
        self.published.store(true, Ordering::Relaxed);
        self.checked_tree = None;
        let publication_kind = if authorization.protected.is_some() {
            "protected_integration"
        } else {
            "candidate_branch"
        };
        self.record_published(publication_kind, &authorization, &commit)
            .await;
        let release_owner = authorization
            .protected
            .as_ref()
            .map(|authorization| authorization.approver_id());
        Ok(
            json!({"status":"published","publication_kind":publication_kind,"repository":authorization.repository,"branch":authorization.branch,"commit":commit,"tree":authorization.tree,"release_owner":release_owner}),
        )
    }
}

fn refused(reason: &dyn std::fmt::Display) -> Value {
    json!({"isError":true,"content":reason.to_string()})
}

impl CheckedTree {
    fn publish_rejection(&self) -> Option<String> {
        let CheckedResult::Failed {
            package, exit_code, ..
        } = &self.result
        else {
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

#[cfg(test)]
#[path = "turn-repository-repetition-tests.rs"]
mod repetition_tests;

fn repeated_failure(
    previous: Option<&CheckedTree>,
    tree: Option<&str>,
    name: &str,
    args: &Value,
    result: &Result<Value, FactoryError>,
) -> bool {
    let Some(previous) = previous else { return false };
    if !matches!(previous.result, CheckedResult::Failed { .. }) {
        return false;
    }
    tree.and_then(|tree| checked_tree(tree, name, args, result))
        .as_ref() == Some(previous)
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
        Some(prior) if matches!(prior.result, CheckedResult::Passed { .. }) => {
            current.map(|_| prior)
        }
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
            package,
            exit_code,
            stdout_tail: diagnostic_tail(&result["stdout"]),
            stderr_tail: diagnostic_tail(&result["stderr"]),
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
        output[output.ceil_char_boundary(output.len().saturating_sub(DIAGNOSTIC_BYTES))..]
            .to_owned()
    })
}

// Tool output is an additional signal. An independent operator receipt is mandatory.
fn test_count(name: &str, args: &Value, result: &Value) -> Option<u64> {
    build_evidence(name, args, result).ok()
}

fn build_evidence(name: &str, args: &Value, result: &Value) -> Result<u64, RejectionCode> {
    let command = evidence_command(name, args, result)?;
    command.count(
        result["stdout"]
            .as_str()
            .ok_or(RejectionCode::VerificationFailed)?,
    )
}

fn evidence_command(
    name: &str,
    args: &Value,
    result: &Value,
) -> Result<CargoVerificationCommand, RejectionCode> {
    // A refused invocation produced no cargo result at all; it is never evidence.
    if result["isError"] == true {
        return Err(RejectionCode::VerificationFailed);
    }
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
    assert_eq!(
        build_evidence(RUN_CARGO_CHECK, &json!({}), &ok),
        Err(RejectionCode::CompileOnly)
    );
    assert_eq!(
        build_evidence(RUN_CARGO_TEST, &json!({"filter":"x"}), &ok),
        Err(RejectionCode::TestsFiltered)
    );
    assert_eq!(
        test_count("run_cargo_test", &json!({"filter":"x"}), &ok),
        None
    );
    for (summary, code) in [
        (
            "0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
            RejectionCode::TestsEmpty,
        ),
        (
            "1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
            RejectionCode::TestsIgnored,
        ),
        (
            "1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s",
            RejectionCode::TestsFiltered,
        ),
    ] {
        let mut result = ok.clone();
        result["stdout"] = json!(format!("test result: ok. {summary}"));
        assert_eq!(test_count(RUN_CARGO_TEST, &json!({}), &result), None);
        assert_eq!(
            build_evidence(RUN_CARGO_TEST, &json!({}), &result),
            Err(code)
        );
    }
}

#[test]
fn refused_outputs_are_never_build_evidence() {
    let refused = json!({"isError":true,"content":"Expected only patch"});
    assert_eq!(
        build_evidence(RUN_CARGO_TEST, &json!({}), &refused),
        Err(RejectionCode::VerificationFailed)
    );
    assert_eq!(
        build_evidence(RUN_CARGO_CHECK, &json!({}), &refused),
        Err(RejectionCode::VerificationFailed)
    );
    assert_eq!(
        next_checked_tree(
            None,
            Some("tree"),
            RUN_CARGO_TEST,
            &json!({"package":"workspace"}),
            &Ok(refused.clone())
        ),
        None
    );
    assert_eq!(
        test_count(RUN_CARGO_TEST, &json!({}), &refused),
        None,
        "a refused result cannot be counted as passing tests"
    );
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
            reason:
                scarlett_runtime::pg::factory_attempt_archive::ExhaustionReason::BudgetExhausted,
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
                && name.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.')
                })
                && !name.starts_with('/')
                && !name.ends_with('/')
                && !name.contains("..")
                && !name.contains("//")
        })
}

fn is_candidate_branch(branch: &str) -> bool {
    branch
        .strip_prefix(CANDIDATE_BRANCH_PREFIX)
        .is_some_and(|name| {
            !name.is_empty()
                && name.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.')
                })
                && !name.starts_with('/')
                && !name.ends_with('/')
                && !name.contains("..")
                && !name.contains("//")
        })
}

#[test]
fn protected_branch_validator_rejects_unprotected_and_malformed_targets() {
    for branch in [
        "main",
        "master",
        "develop",
        "trunk",
        "release/1.0",
        "release/stable/1",
    ] {
        assert!(is_protected_branch(branch), "{branch}");
    }
    for branch in [
        "",
        "feature/main",
        "refs/heads/main",
        "release/",
        "release/../main",
        "release//stable",
        "scarlett/topic",
    ] {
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
        RetirementOutcome::Queued {
            available_at_ms, ..
        } => Ok(json!({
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
        RetirementOutcome::Stale => Err(FactoryError::new(
            "Moved repository attempt is no longer current",
        )),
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
            assert!(
                rejected_publication(&error, "scarlett/work").is_err(),
                "{error:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn completed_cargo_failures_are_repairable_but_interrupted_runs_are_not() {
        let build_failure = Ok(
            json!({"status":"failed","exit_code":101,"stdout":"error: could not compile `workspace`","stderr":""}),
        );
        assert!(
            checked_tree(
                "tree",
                RUN_CARGO_TEST,
                &json!({"package":"workspace"}),
                &build_failure
            )
            .is_some()
        );
        for status in ["timed_out", "cancelled", "output_limit"] {
            let interrupted = Ok(
                json!({"status":status,"exit_code":null,"stdout":"error: could not compile `workspace`","stderr":""}),
            );
            assert!(
                checked_tree(
                    "tree",
                    RUN_CARGO_TEST,
                    &json!({"package":"workspace"}),
                    &interrupted
                )
                .is_none()
            );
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
        assert!(matches!(
            &later_failure.result,
            CheckedResult::Passed { .. }
        ));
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
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
         SELECT 1 FROM factory_open_runs r
         JOIN factory_run_bindings b ON b.id::text=r.binding_id AND b.org_id=r.org_id
            AND b.factory_project_id=r.factory_project_id AND b.work_item_id=r.work_item_id
            AND b.thread_id=r.thread_id AND b.session_id=r.session_id
         JOIN scarlett_threads t ON t.id=b.thread_id AND t.\"resourceId\"=b.resource_id
         WHERE r.kickoff_id=$1 AND r.org_id=$4 AND b.id::text=$3 AND r.factory_project_id=$5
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
    .bind(org)
    .bind(project)
    .fetch_one(pool)
    .await
}

#[cfg(target_os = "linux")]
pub(super) fn read_path(
    path: &str,
) -> Option<scarlett_runtime::session_runtime::workspace_fs::WorkspacePath> {
    if Path::new(path).components().any(
        |part| !matches!(part, Component::Normal(segment) if !segment.eq_ignore_ascii_case(".git")),
    ) {
        return None;
    }
    scarlett_runtime::session_runtime::workspace_fs::WorkspacePath::parse(path).ok()
}

#[cfg(target_os = "linux")]
fn read_file(root: &Path, path: &str) -> Result<Value, FactoryError> {
    use scarlett_runtime::session_runtime::workspace_fs::read_checkout_file;
    let invalid = || FactoryError::new("Expected a regular repository file up to 64 KiB");
    let path_in_checkout = read_path(path).ok_or_else(invalid)?;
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

    #[test]
    fn publish_schema_is_stable_and_destination_validation_remains_strict() {
        let first = PublishDestination {
            repository: Some("https://example.invalid/first.git"),
            branch: Some("scarlett/first"),
        };
        let second = PublishDestination {
            repository: Some("https://example.invalid/second.git"),
            branch: Some("scarlett/second"),
        };
        assert_eq!(first.schema(), second.schema());
        for destination in [&first, &second] {
            let repository = destination.repository.expect("configured repository");
            let branch = destination.branch.expect("configured branch");
            assert!(
                destination
                    .validate("https://example.invalid/wrong.git", branch)
                    .is_err()
            );
            assert!(destination.validate(repository, "scarlett/other").is_err());
        }
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn automatic_repository_write_authority_follows_only_the_active_work_binding()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = crate::fresh_schema::tests::Lab::open("repository_write_scope")
            .await?
            .ok_or("requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes")?;
        let binding = "7e210000-0000-4000-8000-000000000001";
        sqlx::query(
            "INSERT INTO scarlett_threads (id, \"resourceId\", title, \"createdAt\", \"updatedAt\")
             VALUES ('thread', 'project', 'Work', now(), now())",
        )
        .execute(&lab.pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
             VALUES ($1::uuid, 'review-org', 'project', 'card', 'work', 'thread', 'project',
                     'session', 'branch', 'active', now())",
        )
        .bind(binding)
        .execute(&lab.pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_open_runs (kickoff_id, binding_id, role, started_by, org_id,
                 factory_project_id, work_item_id, session_id, thread_id, branch, created_at)
             VALUES ('run', $1, 'work', 'factory-rule-dispatcher', 'review-org', 'project', 'card',
                     'session', 'thread', 'branch', now())",
        )
        .bind(binding)
        .execute(&lab.pool)
        .await?;
        assert!(active_write_binding(&lab.pool, "run", None, binding, "review-org", "project").await?);
        assert!(!active_write_binding(&lab.pool, "run", None, "another-binding", "review-org", "project").await?);
        assert!(!active_write_binding(&lab.pool, "run", None, binding, "other-org", "project").await?);
        assert!(!active_write_binding(&lab.pool, "run", None, binding, "review-org", "other-project").await?);
        sqlx::query("UPDATE factory_run_bindings SET status = 'revoked', revoked_at = now() WHERE id = $1::uuid")
            .bind(binding).execute(&lab.pool).await?;
        assert!(!active_write_binding(&lab.pool, "run", None, binding, "review-org", "project").await?);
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

#[cfg(test)]
mod publication_wait_tests {
    use super::*;
    use scarlett_runtime::artifacts::rejection::RejectionCode;
    use scarlett_runtime::run_start::checkout::{PublicationLease, exchange, provision};
    use scarlett_runtime::run_start::session::RunBinding;
    use scarlett_runtime::sandbox::AllowedRoots;
    use std::fs;
    use std::process::Command;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const CHILD: &str = "SCARLETT_PUBLICATION_WAIT_CHILD";
    const PUBLISHING: &str = "publishing_asks_the_independent_verifier_and_obeys_its_answer";
    const REVIEWING: &str = "only_a_review_of_outside_content_gets_a_checkout";
    const REMOTE: &str = "https://example.invalid/fixture.git";
    const BRANCH: &str = "scarlett/fixture";
    const PATCH: &str = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-// wrong\n+// right\n";

    fn git(directory: &Path, args: &[&str]) -> TestResult<String> {
        let output = Command::new("/usr/bin/git")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(directory)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()?;
        assert!(output.status.success(), "git {args:?}");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    /// Prepares the files and runs the named test again with the server's settings.
    fn run_as_server(name: &str) -> TestResult {
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        for name in [
            "requests",
            "receipts",
            "artifacts",
            "sandbox",
            "seed",
            "seed/src",
            "seed/tests",
        ] {
            fs::create_dir(dir.join(name))?;
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o700))?;
        }
        let seed = dir.join("seed");
        fs::write(seed.join("src/lib.rs"), "// wrong\n")?;
        fs::write(seed.join("tests/lib.rs"), "// wrong\n")?;
        fs::write(
            seed.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::write(
            seed.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
        )?;
        git(&seed, &["init", "-q", "-b", "main"])?;
        git(&seed, &["add", "."])?;
        git(&seed, &["commit", "-qm", "base"])?;
        git(&seed, &["checkout", "-qb", "change"])?;
        fs::write(seed.join("src/lib.rs"), "// changed\n")?;
        git(&seed, &["commit", "-qam", "change"])?;
        git(&seed, &["checkout", "-q", "main"])?;
        git(&dir, &["clone", "-q", "--bare", "seed", "mirror.git"])?;
        fs::write(
            dir.join("repositories.json"),
            json!([{
                "org_id": "local", "factory_project_id": "project",
                "mirror_path": dir.join("mirror.git"), "remote_url": REMOTE,
                "publish_branch": BRANCH, "revision": git(&seed, &["rev-parse", "HEAD"])?
            }])
            .to_string(),
        )?;
        fs::write(
            dir.join("policy.json"),
            json!({"repositories": [{
                "org_id": "local", "factory_project_id": "project", "repository": REMOTE,
                "mirror_path": dir.join("mirror.git"), "trusted_ref": "refs/heads/main",
                "packages": [{"name": "fixture", "required_tests": ["example"]}]
            }]})
            .to_string(),
        )?;
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.join("policy.json"), fs::Permissions::from_mode(0o600))?;
        }
        fs::write(dir.join("verifier.pub"), [7; 32])?;
        let test = format!("{}::{name}", module_path!());
        let test = test.split_once("::").ok_or("test path")?.1;
        let status = Command::new(std::env::current_exe()?)
            .args([test, "--exact", "--nocapture"])
            .env(CHILD, &dir)
            .env(
                "SCARLETT_LOCAL_REPOSITORY_MAP",
                dir.join("repositories.json"),
            )
            .env("SCARLETT_VERIFICATION_REQUESTS", dir.join("requests"))
            .env("SCARLETT_VERIFICATION_WAIT_SECONDS", "60")
            .env("SCARLETT_VERIFIED_RECEIPTS", dir.join("receipts"))
            .env("SCARLETT_ARTIFACT_STORE", dir.join("artifacts"))
            .env("SCARLETT_VERIFIER_PUBLIC_KEY", dir.join("verifier.pub"))
            .env("SCARLETT_VERIFIED_TOOLCHAIN", "fixture toolchain")
            .env("SCARLETT_VERIFIER_POLICY", dir.join("policy.json"))
            .env("SCARLETT_CARGO", env!("CARGO"))
            .env(
                "SCARLETT_RUSTC",
                Path::new(env!("CARGO")).with_file_name("rustc"),
            )
            .status()?;
        assert!(status.success(), "{name} failed as the server");
        Ok(())
    }

    async fn leased_pool(schema: &str, task: &str, binding: &str) -> TestResult<PgPool> {
        let url = std::env::var("SCARLETT_PG_TEST_URL")
            .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable loopback database")?;
        let options: sqlx::postgres::PgConnectOptions = url.parse()?;
        assert!(matches!(
            options.get_host(),
            "127.0.0.1" | "localhost" | "::1"
        ));
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.options([("search_path", schema)]))
            .await?;
        sqlx::raw_sql(&format!(
            "CREATE SCHEMA {schema};
             CREATE TABLE factory_run_bindings (id uuid, org_id text, factory_project_id text,
                 session_id text, resource_id text, thread_id text, status text, role text,
                 work_item_id text, stop_requested_at timestamptz);
             CREATE TABLE scarlett_threads (id text, \"resourceId\" text, metadata jsonb);
             CREATE TABLE source_control_sessions (session_id text, org_id text,
                 factory_project_id text, project_repository_id text);
             CREATE TABLE factory_project_repositories (id uuid, connection_id text);
             CREATE TABLE factory_project_source_control_connections (id uuid,
                 factory_project_id text);
             CREATE TABLE factory_open_runs (kickoff_id text, binding_id text, org_id text,
                 factory_project_id text, work_item_id text, thread_id text, session_id text,
                 started_by text, role text, ended_at bigint, closed_at bigint);
             CREATE TABLE factory_pending_starts (id uuid, claim_generation bigint,
                 lease_owner text, status text, lease_expires_at timestamptz);
             CREATE TABLE factory_verification_rejections (
                 id uuid PRIMARY KEY, category text NOT NULL, code text NOT NULL,
                 message text NOT NULL, task_id uuid, generation bigint,
                 worker_id text, tree text, created_at timestamptz NOT NULL);
             INSERT INTO factory_run_bindings VALUES ('{binding}', 'local', 'project', 'session',
                 'project', 'thread', 'active', 'work', 'item', NULL);
             INSERT INTO scarlett_threads VALUES ('thread', 'project', '{{}}');
             INSERT INTO factory_open_runs VALUES ('run', '{binding}', 'local', 'project', 'item',
                 'thread', 'session', 'local', 'work', NULL, NULL);
             INSERT INTO factory_pending_starts VALUES
                 ('{task}', 3, 'worker:1', 'leased', now() + interval '10 minutes');"
        ))
        .execute(&pool)
        .await?;
        Ok(pool)
    }

    /// Plays the verifier: waits for one request, checks it and answers it.
    async fn answer(
        requests: &Path,
        tree: &str,
        reply: exchange::VerificationAnswer,
    ) -> TestResult {
        let id = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let found = fs::read_dir(requests)?.find_map(|entry| {
                    let name = entry.ok()?.file_name();
                    exchange::request_id(name.to_str()?).map(str::to_owned)
                });
                if let Some(id) = found {
                    return Ok::<_, std::io::Error>(id);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| "publishing never asked the independent verifier")??;
        let request = exchange::read_request(requests, &id, chrono::Utc::now().timestamp())
            .map_err(|code| format!("the server wrote an invalid request: {code:?}"))?;
        assert_eq!(
            (
                request.tree.as_str(),
                request.package.as_str(),
                request.passed,
                request.generation
            ),
            (tree, "fixture", 1, 3)
        );
        assert_eq!(
            (request.repository.as_str(), request.branch.as_str()),
            (REMOTE, BRANCH)
        );
        Ok(exchange::finish_request(requests, &id, &reply)?)
    }

    #[tokio::test]
    async fn only_a_review_of_outside_content_gets_a_checkout() -> TestResult {
        let Some(dir) = std::env::var_os(CHILD).map(std::path::PathBuf::from) else {
            return run_as_server(REVIEWING);
        };
        let schema = format!("isolated_review_{}", uuid::Uuid::new_v4().simple());
        let binding = uuid::Uuid::new_v4().to_string();
        let pool = leased_pool(&schema, &uuid::Uuid::new_v4().to_string(), &binding).await?;
        // Outside content keeps its memory in its own session, not the project's.
        sqlx::raw_sql(
            "UPDATE factory_run_bindings SET resource_id = 'session';
             UPDATE scarlett_threads SET \"resourceId\" = 'session';",
        )
        .execute(&pool)
        .await?;
        let run = RunBinding {
            id: binding,
            session_id: "session".into(),
            resource_id: "session".into(),
            thread_id: "thread".into(),
        };
        let roots = AllowedRoots {
            worktree: dir.join("sandbox"),
            temp: dir.join("sandbox"),
        };
        let head = git(&dir.join("mirror.git"), &["rev-parse", "change"])?;

        let other = provision(&pool, &run, &roots, None, Some(head.clone()), false, false).await?;
        assert!(other.is_none(), "an isolated build got the repository");

        let checkout = provision(&pool, &run, &roots, None, Some(head.clone()), false, true)
            .await?
            .ok_or("an isolated review got no checkout")?;
        assert_eq!(checkout.observed_parent(), head);
        assert_eq!(
            fs::read_to_string(checkout.roots.worktree.join("src/lib.rs"))?,
            "// changed\n"
        );

        sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
            .execute(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn publishing_asks_the_independent_verifier_and_obeys_its_answer() -> TestResult {
        let Some(dir) = std::env::var_os(CHILD).map(std::path::PathBuf::from) else {
            return run_as_server(PUBLISHING);
        };
        let schema = format!("publication_wait_{}", uuid::Uuid::new_v4().simple());
        let task = uuid::Uuid::new_v4().to_string();
        let binding = uuid::Uuid::new_v4().to_string();
        let pool = leased_pool(&schema, &task, &binding).await?;
        let checkout = provision(
            &pool,
            &RunBinding {
                id: binding.clone(),
                session_id: "session".into(),
                resource_id: "project".into(),
                thread_id: "thread".into(),
            },
            &AllowedRoots {
                worktree: dir.join("sandbox"),
                temp: dir.join("sandbox"),
            },
            Some(PublicationLease {
                task_id: task.clone(),
                generation: 3,
                worker_id: "worker:1".into(),
                worker_principal: "worker".into(),
                pool: pool.clone(),
            }),
            None,
            false,
            false,
        )
        .await?
        .ok_or("no checkout was provisioned")?;
        let mut repository = Repository::new(
            checkout,
            pool.clone(),
            "run",
            Arc::new(AtomicBool::new(false)),
            false,
            AttemptIdentity {
                pending_start_id: task,
                run_id: "run".into(),
                org_id: "local".into(),
                factory_project_id: "project".into(),
                binding_id: binding,
                work_item_id: "item".into(),
                role: "work".into(),
                session_id: "session".into(),
                thread_id: "thread".into(),
                resource_id: "project".into(),
                logical_turn_id: "turn".into(),
                lease_owner: "worker:1".into(),
                attempt_ordinal: 1,
                claim_generation: 3,
            },
            None,
            None,
            tokio::time::Instant::now() + Duration::from_secs(600),
        );
        // With the policy at hand, the server gives the verifier's reasons early.
        for (path, authority) in [
            ("tests/lib.rs", "The operator has to change it on the trusted branch"),
            ("build.rs", "no verifier policy"),
        ] {
            let patch = if path == "build.rs" {
                "--- /dev/null\n+++ b/build.rs\n@@ -0,0 +1 @@\n+fn main() {}\n".to_owned()
            } else {
                PATCH.replace("src/lib.rs", path)
            };
            let refusal = repository.run(APPLY, &json!({"patch": patch}), 1).await?;
            assert_eq!(refusal["isError"], true, "a protected file was changed");
            let reason = refusal["content"].as_str().ok_or("no reason")?;
            assert!(
                reason.contains(path) && reason.contains(authority),
                "{reason}"
            );
        }
        for (tool, args, reason) in [
            (
                READ,
                json!({"path": "src/missing.rs"}),
                "regular repository file",
            ),
            (READ, json!({"file": "src/lib.rs"}), "Expected only path"),
            (
                APPLY,
                json!({"patch": PATCH, "path": "x"}),
                "Expected only patch",
            ),
            (
                APPLY,
                json!({"patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-absent line\n+x\n*** End Patch"}),
                "not in the file",
            ),
        ] {
            let refusal = repository.run(tool, &args, 1).await?;
            assert_eq!(refusal["isError"], true, "{refusal}");
            assert!(
                refusal["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(reason)),
                "{refusal}"
            );
        }

        let applied = repository.run(APPLY, &json!({"patch": PATCH}), 1).await?;
        let tree = applied["tree"].as_str().ok_or("no tree")?.to_owned();
        let added = repository
            .run(
                APPLY,
                &json!({"patch": "*** Begin Patch\n*** Add File: src/extra.rs\n+fn extra() {}\n*** End Patch"}),
                1,
            )
            .await?;
        assert_eq!(added["status"], "applied", "{added}");
        assert_ne!(added["tree"], tree);
        let removed = repository
            .run(
                APPLY,
                &json!({"patch": "*** Begin Patch\n*** Delete File: src/extra.rs\n*** End Patch"}),
                1,
            )
            .await?;
        assert_eq!(removed["tree"], tree, "{removed}");
        let early = json!({"repository": REMOTE, "branch": BRANCH, "tree": tree, "message": "Fix"});
        for (args, reason) in [
            (early.clone(), "requires a successful unfiltered test run"),
            (json!({"branch": BRANCH}), "missing field"),
            (json!({"branch": "feature"}), BRANCH),
        ] {
            let refusal = repository.run(PUBLISH, &args, 1).await?;
            assert_eq!(refusal["isError"], true, "{refusal}");
            assert!(
                refusal["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(reason)),
                "{refusal}"
            );
        }
        let mut gate_output = json!({"status": "succeeded", "exit_code": 0, "stdout": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"});
        repository.visible_test_gate(RUN_CARGO_TEST, &json!({"package":"fixture"}), &mut gate_output);
        assert_eq!(gate_output["locked_test_gate"]["status"], "passed");
        assert_eq!(gate_output["locked_test_gate"]["required_tests"], json!([]));
        let mut filtered = json!({"status":"succeeded","exit_code":0,"stdout":""});
        repository.visible_test_gate(RUN_CARGO_TEST, &json!({"package":"fixture","filter":"example"}), &mut filtered);
        assert_eq!(filtered["locked_test_gate"]["status"], "rejected");
        assert_eq!(filtered["locked_test_gate"]["code"], "tests_filtered");
        repository.record_build(
            RUN_CARGO_TEST,
            &json!({"package": "fixture"}),
            &Ok(json!({"status": "succeeded", "exit_code": 0, "stdout": "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s"})),
        );
        let publish =
            json!({"repository": REMOTE, "branch": BRANCH, "tree": tree, "message": "Fix"});
        let requests = dir.join("requests");
        let oversized = "x".repeat(MAX_COMMIT_MESSAGE_BYTES + 1);
        for (field, value) in [
            ("tree", "0000000000000000000000000000000000000000"),
            ("branch", "scarlett/other"),
            ("message", oversized.as_str()),
            ("message", " "),
            ("repository", "https://example.invalid/other.git"),
        ] {
            let mut wrong = publish.clone();
            wrong[field] = json!(value);
            let refusal = repository.run(PUBLISH, &wrong, 1).await?;
            assert_eq!(refusal["isError"], true, "{refusal}");
        }

        let rejected = exchange::VerificationAnswer::Rejected {
            code: RejectionCode::RequiredTestMissing,
            detail: "fixture detail".into(),
        };
        let (published, answered) = tokio::join!(
            repository.run(PUBLISH, &publish, 1),
            answer(&requests, &tree, rejected)
        );
        answered?;
        let error = published
            .err()
            .ok_or("a rejected candidate was published")?;
        assert!(
            error.0.contains("required_test_missing") && error.0.contains("fixture detail"),
            "{error}"
        );

        // An answer without a receipt ends the wait and grants nothing.
        let (published, answered) = tokio::join!(
            repository.run(PUBLISH, &publish, 1),
            answer(&requests, &tree, exchange::VerificationAnswer::Issued)
        );
        answered?;
        assert_eq!(
            published,
            Err(FactoryError::new(
                "invalid_receipt: Missing independent tree receipt"
            ))
        );

        repository.turn_ends = tokio::time::Instant::now();
        let error = repository
            .run(PUBLISH, &publish, 1)
            .await
            .err()
            .ok_or("published late")?;
        assert!(error.0.contains("Too little time"), "{error}");
        assert_eq!(fs::read_dir(&requests)?.count(), 0);

        sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
            .execute(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }
}
