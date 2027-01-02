use super::{Repeat, Signals, StepInput, StepKind, failure, results};
use crate::flow::store::effect_receipt::{self, Claimed, Effect};
use crate::flow::store::types::StepKey;
use crate::run_start::checkout::{Checkout, PublishError, check_commit_message, validate_revision};
use scarlett_flow::engine::{Outcome, Status};
use serde_json::{Value, json};
use sqlx::{Error, PgPool};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Mutex;
use tokio::time::{Duration, timeout};

pub struct Authorization {
    pub key: StepKey,
    pub project: String,
    pub repository: String,
    pub branch: String,
    pub tree: String,
    pub package: String,
    pub passed: u64,
    pub message: String,
}

impl Authorization {
    fn matches_checkout(
        &self,
        repository: Option<&str>,
        branch: Option<&str>,
        tree: Option<&str>,
    ) -> bool {
        assert!(!self.tree.is_empty());
        assert!(!self.message.is_empty());
        !self.project.trim().is_empty()
            && !self.repository.is_empty()
            && repository == Some(self.repository.as_str())
            && self.branch.starts_with("scarlett/")
            && branch == Some(self.branch.as_str())
            && tree == Some(self.tree.as_str())
            && validate_revision(&self.tree).is_ok()
            && !self.package.trim().is_empty()
            && self.passed > 0
            && check_commit_message(&self.message).is_ok()
    }

    fn permits(&self, input: &StepInput) -> bool {
        assert!(input.claim_no > 0);
        assert!(!self.project.trim().is_empty());
        if self.key != input.key || input.claim_no != 1 || input.job.kind != Publish::NAME {
            return false;
        }
        match &input.job.config {
            Value::Null => true,
            Value::Object(fields) => fields.iter().all(|(field, value)| match field.as_str() {
                "repository" => value.as_str() == Some(self.repository.as_str()),
                "branch" => value.as_str() == Some(self.branch.as_str()),
                _ => false,
            }),
            _ => false,
        }
    }
}

pub struct Publish {
    pool: PgPool,
    owner: String,
    checkout: Checkout,
    authorization: Authorization,
    consumed: AtomicBool,
}

impl Publish {
    pub fn new(
        pool: PgPool,
        owner: String,
        checkout: Checkout,
        authorization: Authorization,
    ) -> Result<Self, Error> {
        if owner.is_empty()
            || checkout.publication_lease().is_none()
            || checkout.artifact_id().is_none()
            || !authorization.matches_checkout(
                checkout.remote_url(),
                checkout.publish_branch(),
                checkout.applied_tree(),
            )
        {
            return Err(Error::Protocol("invalid publication authorization".into()));
        }
        assert!(checkout.publication_lease().is_some());
        assert!(checkout.artifact_id().is_some());
        Ok(Self {
            pool,
            owner,
            checkout,
            authorization,
            consumed: AtomicBool::new(false),
        })
    }

    async fn current(&self) -> bool {
        assert!(!self.owner.is_empty());
        assert!(!self.authorization.project.trim().is_empty());
        let key = self.authorization.key;
        let active = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                SELECT 1 FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
                JOIN flow.shard h USING (shard, engine_version)
                WHERE s.run_id=$1 AND s.execution=$2 AND s.firing=$3 AND s.attempt=$4
                  AND s.queue='publish' AND s.repeat='never' AND s.state='running'
                  AND s.claim_no=1 AND s.claimed_by=$5 AND s.signal IS NULL
                  AND s.claim_until > clock_timestamp() AND r.status IN ('running','waiting-budget')
                  AND r.project_id=$6 AND r.engine_version=$7
                  AND NOT EXISTS (
                      SELECT 1 FROM flow.timer t
                      WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4
                        AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp()
                  )
            )",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .bind(&self.owner)
        .bind(&self.authorization.project)
        .bind(crate::flow::owner::ENGINE_VERSION)
        .fetch_one(&self.pool)
        .await;
        matches!(active, Ok(true))
    }

    fn claimed(&self) -> Claimed<'_> {
        Claimed {
            key: self.authorization.key,
            claim_no: 1,
            owner: &self.owner,
        }
    }

    async fn seal(
        &self,
        sealed: crate::run_start::checkout::SealedPublication,
    ) -> Result<bool, PublishError> {
        effect_receipt::seal(&self.pool, self.claimed(), &sealed)
            .await
            .map_err(|_| PublishError::SealStorage)
    }

    async fn record(&self, commit: &str) {
        let written = match results::finish(self.authorization.key, committed(commit)) {
            Ok(body) => effect_receipt::record(&self.pool, self.claimed(), &body).await,
            Err(error) => Err(error),
        };
        if !matches!(written, Ok(true)) {
            tracing::warn!(
                run = %self.authorization.key.run_id,
                commit,
                error = written.err().map(tracing::field::display),
                "published commit has no effect receipt"
            );
        }
    }

    async fn execute(&self, signals: &Signals) -> Result<String, &'static str> {
        if !self.current().await {
            return Err("inactive_publication");
        }
        let auth = &self.authorization;
        assert!(auth.passed > 0);
        assert!(!auth.repository.is_empty());
        self.checkout
            .require_receipt(&auth.tree, &auth.branch, &auth.package, auth.passed)
            .await
            .map_err(|_| "not_verified")?;
        let fence = Mutex::new(
            self.checkout
                .reserve_publication_lease()
                .await
                .map_err(|_| "inactive_publication")?,
        );
        let commit = self
            .checkout
            .publish(
                &auth.tree,
                &auth.branch,
                &auth.package,
                auth.passed,
                &auth.message,
                &auth.repository,
                None,
                || async {
                    let active = timeout(Duration::from_secs(5), async {
                        if !self.current().await {
                            return false;
                        }
                        let mut lease = fence.lock().await;
                        matches!(
                            self.checkout.refresh_publication_lease(&mut lease).await,
                            Ok(true)
                        )
                    })
                    .await;
                    matches!(active, Ok(true))
                        && !signals.cancel.is_cancelled()
                        && !signals.kill.is_cancelled()
                },
                |sealed| self.seal(sealed),
            )
            .await
            .map_err(|error| match error {
                PublishError::InactiveBinding | PublishError::Interrupted => "inactive_publication",
                PublishError::NotVerified => "not_verified",
                PublishError::TargetOccupied => "target_occupied",
                PublishError::MovedParentAtSeal { .. }
                | PublishError::MovedParentAtDelivery { .. } => "moved_parent",
                _ => "publish_failed",
            })?;
        self.record(&commit).await;
        Ok(commit)
    }
}

pub(super) fn committed(commit: &str) -> Outcome {
    Outcome::new(Status::Success, json!({ "commit": commit }))
}

impl StepKind for Publish {
    const NAME: &'static str = "publish";
    const REPEAT: Repeat = Repeat::Never;

    async fn run(&self, input: StepInput, signals: Signals) -> Outcome {
        if !self.authorization.permits(&input) || self.consumed.swap(true, Ordering::Relaxed) {
            return failure("unauthorized_publication");
        }
        assert_eq!(input.claim_no, 1);
        assert_eq!(input.job.kind, Self::NAME);
        let result = tokio::select! {
            biased;
            () = signals.kill.cancelled() => return Outcome::new(Status::Cancelled, Value::Null),
            () = signals.cancel.cancelled() => return Outcome::new(Status::Cancelled, Value::Null),
            result = self.execute(&signals) => result,
        };
        match result {
            Ok(commit) => committed(&commit),
            Err(class) => failure(class),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::steps::Job;
    use uuid::Uuid;

    fn authorization() -> Authorization {
        Authorization {
            key: StepKey {
                run_id: Uuid::from_u128(1),
                execution: 2,
                firing: 3,
                attempt: 4,
            },
            project: "project".into(),
            repository: "https://example.org/repo".into(),
            branch: "scarlett/candidate".into(),
            tree: "a".repeat(40),
            package: "app".into(),
            passed: 3,
            message: "Apply verified changes".into(),
        }
    }

    fn input(key: StepKey, config: Value) -> StepInput {
        StepInput {
            key,
            job: Job {
                kind: "publish".into(),
                node: "deliver".into(),
                config,
                inputs: vec![json!({"approved": true})],
                generation: 0,
                scope: 0,
                workspace: None,
                stage_id: None,
            },
            claim_no: 1,
        }
    }

    #[test]
    fn approval_cannot_be_reused_for_another_attempt_or_execution() {
        let auth = authorization();
        let key = auth.key;
        assert!(auth.permits(&input(key, json!({}))));
        for stale in [
            StepKey {
                run_id: Uuid::from_u128(2),
                ..key
            },
            StepKey {
                execution: 3,
                ..key
            },
            StepKey { firing: 4, ..key },
            StepKey { attempt: 5, ..key },
        ] {
            assert!(!auth.permits(&input(stale, Value::Null)));
        }
        let mut retry = input(key, Value::Null);
        retry.claim_no = 2;
        assert!(!auth.permits(&retry));
    }

    #[test]
    fn graph_cannot_redirect_or_supply_verification_and_commit_metadata() {
        let auth = authorization();
        for config in [
            json!({"branch": "main"}),
            json!({"repository": "https://example.org/other"}),
            json!({"verified": true, "passed": 3}),
            json!({"message": "Replace approved message"}),
            json!({"tree": auth.tree}),
            json!({"package": "other"}),
            json!({"receipt": "approved"}),
        ] {
            assert!(!auth.permits(&input(auth.key, config)));
        }
    }

    #[test]
    fn checkout_must_match_the_approved_tested_candidate() {
        let mut auth = authorization();
        let repository = Some("https://example.org/repo");
        let branch = Some("scarlett/candidate");
        let tree = Some(auth.tree.as_str());
        assert!(auth.matches_checkout(repository, branch, tree));
        assert!(!auth.matches_checkout(Some("https://example.org/other"), branch, tree));
        assert!(!auth.matches_checkout(repository, Some("scarlett/other"), tree));
        assert!(!auth.matches_checkout(repository, branch, None));
        auth.passed = 0;
        assert!(!auth.matches_checkout(repository, branch, tree));
    }
}
