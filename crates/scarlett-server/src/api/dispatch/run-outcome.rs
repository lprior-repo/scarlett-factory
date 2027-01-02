use chrono::{SecondsFormat, Utc};
use scarlett_core::contracts::factory_phase_outcomes::{
    Outcome as PhaseChoice, pending_phase_outcome, phase_outcomes,
};
use scarlett_core::contracts::open_decisions::{self, SettledDecision};
use scarlett_runtime::pg::factory_dispatch_leases::{LeaseIdentity, begin_claim_transaction};
use scarlett_runtime::pg::factory_open_runs::{FactoryOpenRun, lock_kickoff_lease};
use scarlett_runtime::run_start::{
    kickoff::kickoff_run_id, pending_start::PendingStart, session::RunBinding,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{FromRow, Postgres, Transaction};

use super::ProjectReads;
use super::dispatch_runtime::plan_auto_approved;
use super::feed_events::{Feed, bump_board_version};
use super::factory_intake_board_compile::compile;
use super::intake_registry::registry_snapshot;
use super::work_item_transition::allows_destination;
use super::work_item_transition_store::{
    Allowance, Move, Outcome, commit_with_binding, replay, stage, supported_runner,
};
use super::github_collaborator::PullRequest;

#[path = "plan-scope.rs"]
pub(super) mod plan_scope;

pub(super) fn factory_worker_principal() -> Result<String, String> {
    match std::env::var("SCARLETT_FACTORY_WORKER_ID") {
        Ok(id) if !id.is_empty() && id.len() <= 128 && id.trim() == id
            && !id.chars().any(char::is_control) => Ok(id),
        Err(std::env::VarError::NotPresent) => Ok("factory:local".into()),
        Ok(_) | Err(std::env::VarError::NotUnicode(_)) => {
            Err("SCARLETT_FACTORY_WORKER_ID must name a stable worker principal".into())
        }
    }
}

pub(super) struct ContractAuthor<'a> {
    pub(super) principal: &'a str,
    pub(super) route: &'a scarlett_runtime::fleet_identity::ProviderIdentity,
}

impl ContractAuthor<'_> {
    fn is_smart(&self) -> bool {
        self.route.model_tier() == scarlett_core::fleet::ModelTier::Smart
    }
}

pub(super) struct OutcomeClaim {
    pending_id: String,
    org_id: String,
    factory_project_id: String,
    binding_id: String,
    owner: String,
    attempt: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AttemptIdentity {
    pub(super) pending_start_id: String,
    pub(super) run_id: String,
    pub(super) org_id: String,
    pub(super) factory_project_id: String,
    pub(super) binding_id: String,
    pub(super) work_item_id: String,
    pub(super) role: String,
    pub(super) session_id: String,
    pub(super) thread_id: String,
    pub(super) resource_id: String,
    pub(super) logical_turn_id: String,
    pub(super) lease_owner: String,
    pub(super) attempt_ordinal: i64,
    pub(super) claim_generation: i64,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(super) enum AttemptIdentityError {
    #[error("pending-start lease owner is invalid")]
    InvalidLeaseOwner,
    #[error("pending-start attempt number is invalid")]
    InvalidAttempt,
    #[error("kickoff run does not match the pending-start claim")]
    RunMismatch,
    #[error("kickoff run is missing execution scope")]
    MissingExecutionScope,
}

impl OutcomeClaim {
    pub(super) fn new(record: &PendingStart, owner: &str) -> Self {
        Self {
            pending_id: record.id.clone(),
            org_id: record.org_id.clone(),
            factory_project_id: record.factory_project_id.clone(),
            binding_id: record.binding_id.clone(),
            owner: owner.to_owned(),
            attempt: record.attempts,
        }
    }

    pub(super) fn run_id(&self) -> String {
        kickoff_run_id(&self.pending_id, self.attempt)
    }

    pub(super) fn try_attempt_identity(
        &self,
        run: &FactoryOpenRun,
        binding: &RunBinding,
    ) -> Result<AttemptIdentity, AttemptIdentityError> {
        if self.attempt <= 0 {
            return Err(AttemptIdentityError::InvalidAttempt);
        }
        let claim_generation =
            scarlett_runtime::pg::factory_dispatch_leases::claim_generation(&self.owner)
                .ok_or(AttemptIdentityError::InvalidLeaseOwner)?;
        let claim_generation = i64::try_from(claim_generation.get())
            .map_err(|_| AttemptIdentityError::InvalidLeaseOwner)?;
        if run.kickoff_id != self.run_id()
            || run.org_id != self.org_id
            || run.factory_project_id != self.factory_project_id
            || run.binding_id != self.binding_id
            || run.owner_id.as_deref() != Some(self.owner.as_str())
        {
            return Err(AttemptIdentityError::RunMismatch);
        }
        if run.work_item_id.is_empty()
            || run.role.is_empty()
            || binding.id != self.binding_id
            || run.session_id != binding.session_id
            || run.thread_id != binding.thread_id
            || binding.session_id.is_empty()
            || binding.thread_id.is_empty()
            || binding.resource_id.is_empty()
        {
            return Err(AttemptIdentityError::MissingExecutionScope);
        }
        Ok(AttemptIdentity {
            pending_start_id: self.pending_id.clone(),
            run_id: run.kickoff_id.clone(),
            org_id: run.org_id.clone(),
            factory_project_id: run.factory_project_id.clone(),
            binding_id: run.binding_id.clone(),
            work_item_id: run.work_item_id.clone(),
            role: run.role.clone(),
            session_id: run.session_id.clone(),
            thread_id: run.thread_id.clone(),
            resource_id: binding.resource_id.clone(),
            logical_turn_id: self.logical_turn_id(),
            lease_owner: self.owner.clone(),
            attempt_ordinal: self.attempt,
            claim_generation,
        })
    }

    /// Identity of the kickoff request, shared by every attempt at it. A retry
    /// after a restart or an expired lease gets a new `run_id` but resumes this
    /// turn, so the durable request budget is charged here and not per run.
    pub(super) fn logical_turn_id(&self) -> String {
        format!("factory-kickoff:{}", self.pending_id)
    }

    pub(super) fn publication_lease(
        &self,
        pool: &sqlx::PgPool,
    ) -> Result<super::factory_turn_checkout::PublicationLease, String> {
        let generation =
            scarlett_runtime::pg::factory_dispatch_leases::claim_generation(&self.owner)
                .ok_or("Invalid pending-start generation")?;
        Ok(super::factory_turn_checkout::PublicationLease {
            task_id: self.pending_id.clone(),
            worker_id: self.owner.clone(),
            worker_principal: factory_worker_principal()?,
            generation: generation.get(),
            pool: pool.clone(),
        })
    }

    async fn verify(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        project: &str,
        binding_id: &str,
    ) -> Result<(), String> {
        if self.factory_project_id != project || self.binding_id != binding_id {
            return Err("Factory pending-start scope changed".into());
        }
        let lease = LeaseIdentity {
            id: &self.pending_id,
            org_id: &self.org_id,
            factory_project_id: project,
            owner_id: &self.owner,
        };
        if !lock_kickoff_lease(tx, lease, binding_id, self.attempt)
            .await
            .map_err(|error| error.to_string())?
        {
            return Err("Factory pending-start claim lost".to_owned());
        }
        Ok(())
    }
}

const MAX_REVIEW_ROUNDS: u64 = 3;

#[derive(FromRow)]
struct Card {
    id: String,
    org: String,
    project: String,
    role: String,
    board: String,
    stages: Value,
    stage_history: Value,
    metadata: Value,
    revision: i32,
}

pub(super) struct OutcomeTool {
    binding: RunBinding,
    run_id: String,
    card: Card,
    board_id: String,
    board_revision: i32,
    phases: Map<String, Value>,
    current: String,
    reviewed: bool,
    reported: bool,
}

pub(super) async fn prepare(
    storage: &ProjectReads,
    binding: &RunBinding,
    run_id: &str,
) -> Result<Option<OutcomeTool>, String> {
    let card = sqlx::query_as::<_, Card>(
        "SELECT b.id::text AS id, r.org_id AS org, b.factory_project_id AS project, r.role, COALESCE(b.board, 'work') AS board, b.stages,
                b.stage_history, COALESCE(b.metadata, '{}'::jsonb) AS metadata, b.revision
         FROM factory_run_bindings r JOIN factory_board_items b
           ON b.org_id = r.org_id AND b.factory_project_id = r.factory_project_id AND b.id::text = r.work_item_id
         WHERE r.status = 'active' AND r.id::text = $1
           AND r.stop_requested_at IS NULL
           AND r.thread_id = $2 AND r.session_id = $3 AND r.resource_id = $4"
    )
    .bind(&binding.id)
    .bind(&binding.thread_id)
    .bind(&binding.session_id)
    .bind(&binding.resource_id)
    .fetch_optional(&storage.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(card) = card else { return Ok(None) };
    let Some(current) = stage(&card.stages).map(str::to_owned) else {
        return Ok(None);
    };
    let registry = registry_snapshot(&storage.pool, &card.org, &card.project)
        .await
        .map_err(|error| error.to_string())?;
    if !registry.prepared {
        return Err("Factory board registry could not be prepared".to_owned());
    }
    let Some(board) = registry
        .work
        .into_iter()
        .chain(registry.stored)
        .find(|board| board.key == card.board)
    else {
        return Ok(None);
    };
    if compile(&board.definition).is_none() {
        return Ok(None);
    }
    let phases: Map<_, _> = board.definition["phases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|phase| Some((phase["key"].as_str()?.to_owned(), phase.clone())))
        .collect();
    let Some(phase) = phases.get(&current) else {
        return Ok(None);
    };
    if phase["kind"] != "working"
        || phase["runner"]["context"] != card.role
        || phase_outcomes(&phases, phase, &current).next().is_none()
    {
        return Ok(None);
    }
    Ok(Some(OutcomeTool {
        binding: binding.clone(),
        run_id: run_id.to_owned(),
        card,
        board_id: board.id().to_owned(),
        board_revision: board.revision,
        phases,
        current,
        reviewed: false,
        reported: false,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report<'a> {
    outcome: &'a str,
    reason: &'a str,
}

impl OutcomeTool {
    pub(super) fn schema(&self) -> Value {
        let choices = phase_outcomes(&self.phases, &self.phases[&self.current], &self.current)
            .map(|choice| choice.key)
            .collect::<Vec<_>>();
        json!({"type":"function","function":{
            "name":"factory_report_outcome",
            "description":"Report the current phase outcome. Factory moves the card after this run finishes successfully.",
            "parameters":{"type":"object","properties":{
                "outcome":{"type":"string","enum":choices},
                "reason":{"type":"string","minLength":1,"description":"Briefly explain why the phase ended this way."}},
                "required":["outcome","reason"],"additionalProperties":false}
        }})
    }

    pub(super) async fn execute(
        &mut self,
        storage: &ProjectReads,
        feed: &Feed,
        claim: &OutcomeClaim,
        args: &Value,
    ) -> Result<Value, String> {
        let choices = phase_outcomes(&self.phases, &self.phases[&self.current], &self.current)
            .map(|choice| choice.key)
            .collect::<Vec<_>>();
        let report = Report::deserialize(args).map_err(|error| error.to_string());
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                return Ok(json!({"isError":true,"content":format!(
                    "Invalid factory_report_outcome arguments: {error}. Provide \"outcome\" (one of {choices:?}) and a non-empty \"reason\".")}));
            }
        };
        let reason = report.reason.trim();
        if reason.is_empty() {
            return Ok(
                json!({"isError":true,"content":"reason must not be empty. Briefly explain why the phase ended this way."}),
            );
        }
        let choice = phase_outcomes(&self.phases, &self.phases[&self.current], &self.current)
            .find(|choice| choice.key == report.outcome)
            .ok_or_else(|| "Undeclared phase outcome".to_owned());
        let choice = match choice {
            Ok(choice) => choice,
            Err(_) => {
                return Ok(json!({"isError":true,"content":format!(
                    "Undeclared phase outcome {:?}. Allowed outcomes: {:?}.", report.outcome, choices)}));
            }
        };
        if self.plan_exit()
            && self
                .phases
                .get(choice.to)
                .is_some_and(|phase| phase["kind"] == "working")
            && !self.plan_approved()
        {
            return Ok(
                json!({"isError":true,"content":"The Planning phase advances only after the user approves a submitted plan."}),
            );
        }
        let reason = if reason.chars().count() > 1000 {
            format!("{}…", reason.chars().take(999).collect::<String>())
        } else {
            reason.to_owned()
        };
        let stamp = self.outcome_stamp(&choice, &reason);
        self.card.revision = self
            .persist(storage, claim, json!({"phaseOutcome":stamp}), None)
            .await?;
        self.reported = true;
        feed.touch(&self.card.project);
        let target = self
            .phases
            .get(choice.to)
            .and_then(|phase| phase["name"].as_str())
            .unwrap_or(choice.to);
        Ok(
            json!({"status":"reported","outcome":choice.key,"label":choice.label,"to":target,
            "note":"Factory moves the card once this run ends. Finish your reply, then stop."}),
        )
    }

    fn outcome_stamp(&self, choice: &PhaseChoice<'_>, reason: &str) -> Value {
        json!({"phase":self.current,"outcome":choice.key,"to":choice.to,"reason":reason,
            "source":"reported","at":Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true),
            "bindingId":self.binding.id,"runId":self.run_id,"boardRevision":self.board_revision})
    }

    fn review_outcome(&self) -> Option<PhaseChoice<'_>> {
        phase_outcomes(&self.phases, &self.phases[&self.current], &self.current).find(|choice| {
            self.phases.get(choice.to).is_some_and(|phase| {
                phase["kind"] == "working" && phase["runner"]["context"] == "review"
            })
        })
    }

    pub(super) fn reviewed(&self) -> bool {
        self.reviewed
    }

    pub(super) fn org(&self) -> &str {
        &self.card.org
    }
    pub(super) fn project(&self) -> &str {
        &self.card.project
    }

    fn rework_outcome(&self) -> Option<String> {
        phase_outcomes(&self.phases, &self.phases[&self.current], &self.current)
            .filter(|choice| {
                self.phases.get(choice.to).is_some_and(|phase| {
                    phase["kind"] == "working"
                        && phase["runner"]["context"] != "review"
                        && allows_destination(phase, &self.current)
                })
            })
            .last()
            .map(|choice| choice.key.to_owned())
    }

    async fn wrote_pull_request(&self, storage: &ProjectReads) -> Result<bool, String> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM factory_board_items b
                 JOIN factory_work_item_sources s ON s.org_id = b.org_id
                  AND s.factory_project_id = b.factory_project_id
                  AND s.work_item_id = b.work_item_id
                 WHERE b.org_id = $3 AND b.factory_project_id = $1 AND b.id::text = $2
                   AND s.source_type = 'pull-request' AND s.state = 'open'
                   AND s.metadata->'factoryAuthored' = 'true'::jsonb
                   AND s.metadata->'githubPullRequestNumber' = b.metadata->'openPullRequestNumber')",
        )
        .bind(&self.card.project)
        .bind(&self.card.id)
        .bind(&self.card.org)
        .fetch_one(&storage.pool)
        .await
        .map_err(|error| error.to_string())
    }

    pub(super) async fn settle_review(
        &mut self,
        storage: &ProjectReads,
        feed: &Feed,
        claim: &OutcomeClaim,
        verdict: &super::turn_review::RecordedVerdict,
    ) -> Result<String, String> {
        self.reviewed = true;
        self.card.revision = verdict.card_revision;
        let rounds = if verdict.approved {
            0
        } else {
            self.card.metadata["reviewRounds"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(1)
        };
        self.card.revision = self
            .persist(
                storage,
                claim,
                json!({"reviewRounds":rounds,"reviewFindings":verdict.findings,
                    "finalSmartEscalation": !verdict.approved && rounds == MAX_REVIEW_ROUNDS}),
                None,
            )
            .await?;
        feed.touch(&self.card.project);
        if verdict.approved {
            return Ok(
                "The card stays here until a person merges the pull request. Finish your reply, then stop."
                    .to_owned(),
            );
        }
        if !self.wrote_pull_request(storage).await? {
            return Ok(
                "Factory did not write this pull request, so the card stays here for a person. Finish your reply, then stop."
                    .to_owned(),
            );
        }
        if rounds > MAX_REVIEW_ROUNDS {
            return Ok(format!(
                "Changes were requested {rounds} times, so the card stays here for a person to decide. Finish your reply, then stop."
            ));
        }
        let Some(outcome) = self.rework_outcome() else {
            return Ok(
                "The card stays here for a person. Finish your reply, then stop.".to_owned(),
            );
        };
        let reported = self
            .execute(
                storage,
                feed,
                claim,
                &json!({"outcome":outcome,"reason":format!("The review requested changes: {}", verdict.findings)}),
            )
            .await?;
        Ok(format!(
            "Factory moves the card back to {} once this run ends. Finish your reply, then stop.",
            reported["to"].as_str().unwrap_or(&outcome)
        ))
    }

    fn plan_approved(&self) -> bool {
        let exit = &self.card.metadata["phaseExit"];
        exit["tool"] == "submit_plan"
            && exit["phase"] == self.current
            && exit["runId"] == self.run_id
            && exit["bindingId"] == self.binding.id
            && exit["boardRevision"] == self.board_revision
    }

    pub(super) fn plan_exit(&self) -> bool {
        let exit = &self.phases[&self.current]["exitTool"];
        exit == "submit_plan" || exit["id"] == "submit_plan"
    }

    pub(super) async fn store_contract_draft(&self, storage: &ProjectReads, claim: &OutcomeClaim, draft: &Value, author: ContractAuthor<'_>) -> Result<(), String> {
        if !self.plan_exit() || author.principal.trim().is_empty() {
            return Err("Contract requires a bound planning run and author".to_owned());
        }
        if !author.is_smart() {
            return Err("Contract authoring requires the smart tier".to_owned());
        }
        let contract: scarlett_core::contract_clauses::ClauseContract =
            serde_json::from_value(draft["contract"].clone()).map_err(|_| "Invalid contract")?;
        contract.validate()?;
        if contract.state != scarlett_core::contract_clauses::ContractState::Draft {
            return Err("Contract must be a draft".into());
        }
        let source = draft["acceptance_test"].as_str().ok_or("Contract acceptance tests are missing")?;
        scarlett_runtime::pg::clause_contracts::validate_test_matrix(source.as_bytes(), contract.clauses.len())?;
        let route = author.route;
        let author = author.principal;
        let version = i32::try_from(contract.version).map_err(|_| "Invalid contract version")?;
        let mut tx = begin_claim_transaction(&storage.pool).await.map_err(|error| error.to_string())?;
        claim.verify(&mut tx, &self.card.project, &self.binding.id).await?;
        let result = sqlx::query("INSERT INTO factory_contract_submissions (org_id,factory_project_id,work_item_id,version,author_run_id,author_id,draft,author_tier,author_provider,author_model,expected_version) SELECT b.org_id,b.factory_project_id,b.work_item_id,$4,$5,$6,$7,'smart',$8,$9,COALESCE((SELECT MAX(c.version) FROM factory_clause_contracts c WHERE c.org_id=b.org_id AND c.factory_project_id=b.factory_project_id AND c.work_item_id=b.work_item_id AND c.state='accepted'),0) FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 ON CONFLICT DO NOTHING")
            .bind(&self.card.org).bind(&self.card.project).bind(&self.card.id).bind(version).bind(&self.run_id).bind(author).bind(draft)
            .bind(route.provider()).bind(route.model()).execute(&mut *tx).await.map_err(|error| error.to_string())?;
        if result.rows_affected() == 0 {
            let same: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_contract_submissions s JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id AND b.work_item_id=s.work_item_id WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 AND s.version=$4 AND s.author_run_id=$5 AND s.author_id=$6 AND s.draft=$7 AND s.decision='pending')")
                .bind(&self.card.org).bind(&self.card.project).bind(&self.card.id).bind(version).bind(&self.run_id).bind(author).bind(draft).fetch_one(&mut *tx).await.map_err(|error| error.to_string())?;
            if !same { return Err("Contract version is already in use".to_owned()); }
        }
        claim.verify(&mut tx, &self.card.project, &self.binding.id).await?;
        tx.commit().await.map_err(|error| error.to_string())
    }

    pub(super) async fn reject_contract_draft(&self, storage: &ProjectReads, claim: &OutcomeClaim, draft: &Value, author: &str, reviewer: &str) -> Result<(), String> {
        if reviewer.is_empty() || reviewer == author { return Err("A different principal must review the contract".to_owned()); }
        let version = draft["contract"]["version"].as_i64().and_then(|value| i32::try_from(value).ok()).ok_or("Invalid contract version")?;
        let mut tx = begin_claim_transaction(&storage.pool).await.map_err(|error| error.to_string())?;
        claim.verify(&mut tx, &self.card.project, &self.binding.id).await?;
        let changed = sqlx::query("UPDATE factory_contract_submissions s SET decision='rejected',reviewer_id=$7,reviewed_at=now() FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 AND s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id AND s.version=$4 AND s.author_run_id=$5 AND s.author_id=$6 AND s.author_id<>$7 AND s.draft=$8 AND s.decision='pending'")
            .bind(&self.card.org).bind(&self.card.project).bind(&self.card.id).bind(version).bind(&self.run_id).bind(author).bind(reviewer).bind(draft).execute(&mut *tx).await.map_err(|error| error.to_string())?;
        if changed.rows_affected() != 1 { return Err("Contract draft or reviewer no longer matches".to_owned()); }
        claim.verify(&mut tx, &self.card.project, &self.binding.id).await?;
        tx.commit().await.map_err(|error| error.to_string())
    }

    #[cfg(test)]
    pub(super) async fn approve_plan(
        &mut self,
        storage: &ProjectReads,
        feed: &Feed,
        claim: &OutcomeClaim,
        settled: &[SettledDecision],
        reviewed_contract: Option<Value>,
    ) -> Result<(), String> {
        self.approve_scoped_plan(storage, feed, claim, settled, reviewed_contract, None).await
    }

    pub(super) async fn approve_scoped_plan(
        &mut self, storage: &ProjectReads, feed: &Feed, claim: &OutcomeClaim,
        settled: &[SettledDecision], reviewed_contract: Option<Value>, scope: Option<plan_scope::Scope>,
    ) -> Result<(), String> {
        if self.plan_exit() {
            if self.card.metadata["scopeSplit"] == true {
                return Err("This work item has already been split.".to_owned());
            }
            let at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let stamp = json!({
                "phase":self.current,"tool":"submit_plan","at":at,
                "bindingId":self.binding.id,"runId":self.run_id,"boardRevision":self.board_revision,
            });
            let mut update = open_decisions::contract_update(&self.card.id, &self.card.metadata["openDecisions"], settled)?;
            update["phaseExit"] = stamp;
            update["planApprovedAt"] = Value::from(at);
            if let Some(contract) = reviewed_contract {
                update["reviewedContract"] = contract;
            }
            if let Some(scope) = &scope { scope.stamp(&mut update); }
            self.card.revision = self.persist_effects(storage, claim, update.clone(), None, scope.as_ref()).await?;
            self.card.metadata["scopeSplit"] = update["scopeSplit"].take();
            self.card.metadata["phaseExit"] = update["phaseExit"].take();
            self.card.metadata["openDecisions"] = update["openDecisions"].take();
            self.card.metadata["decisionClauses"] = update["decisionClauses"].take();
            feed.touch(&self.card.project);
        }
        Ok(())
    }

    pub(super) async fn keep_answers(
        &mut self,
        storage: &ProjectReads,
        feed: &Feed,
        claim: &OutcomeClaim,
        settled: &[SettledDecision],
    ) -> Result<(), String> {
        let mut update = open_decisions::contract_update(&self.card.id, &self.card.metadata["openDecisions"], settled)?;
        self.card.revision = self.persist(storage, claim, update.clone(), None).await?;
        self.card.metadata["openDecisions"] = update["openDecisions"].take();
        self.card.metadata["decisionClauses"] = update["decisionClauses"].take();
        feed.touch(&self.card.project);
        Ok(())
    }

    pub(super) fn decision_contract(&self) -> (&str, &Value) {
        (&self.card.id, &self.card.metadata["openDecisions"])
    }

    pub(super) fn card_id(&self) -> &str {
        &self.card.id
    }

    pub(super) async fn auto_approves_plan(&self, storage: &ProjectReads) -> bool {
        self.plan_exit()
            && plan_auto_approved(&storage.pool, &self.card.org, &self.card.project, &self.card.id)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "plan approval rule could not be read");
                    false
                })
    }

    pub(super) async fn attach_pull_request(
        &mut self,
        storage: &ProjectReads,
        feed: &Feed,
        claim: &OutcomeClaim,
        pull: &PullRequest,
        branch: &str,
        head: &str,
    ) -> Result<(), String> {
        let mut update = json!({
            "openPullRequestNumber": pull.number,
            "pullRequestHeadSha": head,
            "pullRequestHeadAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            "pullRequestRunId": self.run_id,
        });
        if !self.reported
            && !self.plan_exit()
            && let Some(choice) = self.review_outcome()
        {
            let reason = format!("Opened pull request #{}.", pull.number);
            update["phaseOutcome"] = self.outcome_stamp(&choice, &reason);
        }
        self.card.revision = self.persist(storage, claim, update, Some((pull, branch, head))).await?;
        feed.touch(&self.card.project);
        Ok(())
    }

    async fn publish_contract(&self, tx: &mut Transaction<'_, Postgres>, contract: &Value) -> Result<i32, String> {
        let card = &self.card;
        let version = contract["draft"]["contract"]["version"].as_i64()
            .and_then(|version| i32::try_from(version).ok()).ok_or("Invalid contract version")?;
        let reviewer = contract["reviewer"].as_str().filter(|id| !id.is_empty()).ok_or("Missing reviewer")?;
        let author = contract["author"].as_str().filter(|id| !id.is_empty()).ok_or("Missing author")?;
        if reviewer == author { return Err("A different principal must review the contract".to_owned()); }
        let clauses = &contract["draft"]["contract"]["clauses"];
        let changes = contract.get("approvedTestChanges").filter(|value| !value.is_null());
        let changes: Vec<scarlett_core::contract_clauses::ApprovedTestChange> = match changes {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| "Invalid approved test changes")?,
            None => Vec::new(),
        };
        if !scarlett_core::contract_clauses::valid_test_changes(&changes) {
            return Err("Invalid or duplicate approved test identity".to_owned());
        }
        let work_item: String = sqlx::query_scalar("SELECT work_item_id FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
            .bind(&card.org).bind(&card.project).bind(&card.id).fetch_one(&mut **tx).await.map_err(|error| error.to_string())?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("{}:{}:{}", card.org, card.project, work_item)).execute(&mut **tx).await.map_err(|error| error.to_string())?;
        let previous: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM factory_clause_contracts WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND state='accepted'")
            .bind(&card.org).bind(&card.project).bind(&work_item).fetch_one(&mut **tx).await.map_err(|error| error.to_string())?;
        let expected: Option<i32> = sqlx::query_scalar("SELECT expected_version FROM factory_contract_submissions WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND version=$4 AND author_run_id=$5 AND author_id=$6 AND draft=$7 AND decision='pending' AND author_tier='smart' FOR UPDATE")
            .bind(&card.org).bind(&card.project).bind(&work_item).bind(version).bind(&self.run_id).bind(author).bind(&contract["draft"]).fetch_optional(&mut **tx).await.map_err(|error| error.to_string())?;
        if expected != Some(previous) || version <= previous {
            return Err("Contract version conflict".to_owned());
        }
        if let Some(gate_config) = contract.get("gate_config") {
            let signoff: Option<scarlett_core::protected_core::OwnerSignoff> = contract.get("owner_signoff").and_then(|v| serde_json::from_value(v.clone()).ok());
            if reviewer != scarlett_core::protected_core::OWNER_PRINCIPAL { return Err("Protected core requires the owner as reviewer".to_owned()); }
            scarlett_runtime::pg::protected_gate_freezes::freeze_for_contract(&mut **tx, &card.org, &card.project, &work_item, version, gate_config, signoff.as_ref()).await.map_err(|error| error.to_string())?;
        }
        sqlx::query("UPDATE factory_clause_contracts SET state='superseded' WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND state='accepted'")
            .bind(&card.org).bind(&card.project).bind(&work_item).execute(&mut **tx).await.map_err(|error| error.to_string())?;
        let cause = (previous > 0).then_some("contract_wrong");
        sqlx::query("INSERT INTO factory_clause_contracts (org_id,factory_project_id,work_item_id,version,state,clauses,approved_test_changes,revision_cause) VALUES ($1,$2,$3,$4,'accepted',$5,$6,$7)")
            .bind(&card.org).bind(&card.project).bind(&work_item).bind(version).bind(clauses).bind(sqlx::types::Json(changes)).bind(cause).execute(&mut **tx).await.map_err(|error| error.to_string())?;
        let reviewed = sqlx::query("UPDATE factory_contract_submissions SET decision='approved',reviewer_id=$7,reviewed_at=now() WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND version=$4 AND author_run_id=$5 AND author_id=$6 AND author_id<>$7 AND draft=$8 AND decision='pending'")
            .bind(&card.org).bind(&card.project).bind(&work_item).bind(version).bind(&self.run_id).bind(author).bind(reviewer).bind(&contract["draft"]).execute(&mut **tx).await.map_err(|error| error.to_string())?;
        if reviewed.rows_affected() != 1 { return Err("Contract draft or reviewer no longer matches".to_owned()); }
        Ok(version)
    }

    async fn persist(
        &self,
        storage: &ProjectReads,
        claim: &OutcomeClaim,
        stamp: Value,
        pull: Option<(&PullRequest, &str, &str)>,
    ) -> Result<i32, String> {
        self.persist_effects(storage, claim, stamp, pull, None).await
    }

    async fn persist_effects(
        &self, storage: &ProjectReads, claim: &OutcomeClaim, stamp: Value,
        pull: Option<(&PullRequest, &str, &str)>, plan_scope: Option<&plan_scope::Scope>,
    ) -> Result<i32, String> {
        let card = &self.card;
        let mut tx = begin_claim_transaction(&storage.pool)
            .await
            .map_err(|error| error.to_string())?;
        claim
            .verify(&mut tx, &card.project, &self.binding.id)
            .await?;
        let mut stamp = stamp;
        let version = if let Some(contract) = stamp.get("reviewedContract") {
            Some(self.publish_contract(&mut tx, contract).await?)
        } else {
            None
        };
        if let Some(version) = version {
            stamp["contractVersion"] = json!(version);
        }
        if pull.is_some_and(|(pull, _, head)| {
            card.metadata["openPullRequestNumber"].as_u64() != Some(pull.number)
                || card.metadata["pullRequestHeadSha"] != head
        }) {
            stamp = super::run_api::board_requests::heads::review_reset(stamp);
        }
        let updated = sqlx::query_scalar::<_, i32>(
            "WITH scope AS (
                SELECT r.work_item_id FROM factory_run_bindings r JOIN factory_boards d
                  ON d.org_id=r.org_id AND d.factory_project_id=r.factory_project_id
                WHERE r.org_id=$14 AND r.factory_project_id=$1 AND r.work_item_id=$2
                  AND r.id::text=$3 AND r.status='active' AND r.role=$4 AND r.stop_requested_at IS NULL
                  AND r.thread_id=$5 AND r.session_id=$6 AND r.resource_id=$7
                  AND d.id::text=$8 AND d.revision=$9 FOR UPDATE OF r FOR SHARE OF d
             )
             UPDATE factory_board_items b SET metadata=COALESCE(metadata,'{}'::jsonb) || $10::jsonb,
                  revision=revision+1, updated_at=date_trunc('milliseconds',clock_timestamp()),
                  changed_at=GREATEST(date_trunc('milliseconds',clock_timestamp()),
                    date_trunc('milliseconds',changed_at) + interval '1 millisecond')
             FROM scope WHERE b.org_id=$14 AND b.factory_project_id=$1 AND b.id::text=scope.work_item_id
                  AND b.revision=$11 AND COALESCE(b.board,'work')=$12 AND b.stages=$13 RETURNING b.revision"
        )
        .bind(&card.project)
        .bind(&card.id)
        .bind(&self.binding.id)
        .bind(&card.role)
        .bind(&self.binding.thread_id)
        .bind(&self.binding.session_id)
        .bind(&self.binding.resource_id)
        .bind(&self.board_id)
        .bind(self.board_revision)
        .bind(stamp)
        .bind(card.revision)
        .bind(&card.board)
        .bind(&card.stages)
        .bind(&card.org)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "The bound Factory card, board or session changed".to_owned())?;
        if let Some(scope) = plan_scope {
            scope.split(&mut tx, &card.org, &card.project, &card.id).await?;
        }
        if let Some((pull, branch, head)) = pull {
            attach_source(&mut tx, card, pull)
                .await
                .map_err(|error| error.to_string())?;
            if let Some(repository) = pull.repository_id {
                super::run_api::board_requests::associate(&storage.github_endpoint, &mut tx, &card.org, &card.project, &self.binding.id,
                    "github", repository, pull.number, &pull.url, branch, head, Some(&self.run_id))
                    .await.map_err(|error| error.to_string())?;
            }
        }
        bump_board_version(&mut *tx, &card.org, &card.project)
            .await
            .map_err(|error| error.to_string())?;
        claim
            .verify(&mut tx, &card.project, &self.binding.id)
            .await?;
        tx.commit().await.map_err(|error| error.to_string())?;
        Ok(updated)
    }
}

async fn attach_source(
    tx: &mut Transaction<'_, Postgres>,
    card: &Card,
    pull: &PullRequest,
) -> Result<(), sqlx::Error> {
    let external = match pull.repository_id {
        Some(repository) => format!(
            "pull-request:github:{repository}:pull-request:{}",
            pull.number
        ),
        None => format!("pull-request:github-pr:{}", pull.number),
    };
    let metadata = json!({
        "githubRepositoryId": pull.repository_id,
        "githubPullRequestNumber": pull.number,
        "factoryAuthored": true,
        "state": "open",
        "merged": false,
        "draft": false,
    });
    sqlx::query(
        "INSERT INTO factory_work_item_sources
            (id, org_id, factory_project_id, work_item_id, provider, integration_id,
             source_type, external_id, source_key, url, key, state, labels, metadata, role,
             revision, created_at, updated_at)
         SELECT gen_random_uuid(), org_id, factory_project_id, work_item_id, 'github', 'github',
             'pull-request', $3, 'github:' || $3, $4, $5, 'open', '[]'::jsonb, $6, 'attached',
             1, now(), now()
         FROM factory_board_items
         WHERE org_id = $7 AND factory_project_id = $1 AND id::text = $2
         ON CONFLICT DO NOTHING",
    )
    .bind(&card.project)
    .bind(&card.id)
    .bind(external)
    .bind(&pull.url)
    .bind(format!("#{}", pull.number))
    .bind(metadata)
    .bind(&card.org)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) enum Finished {
    Accepted,
    NoReport,
    Superseded,
}

#[derive(Debug)]
pub(super) enum FinishError {
    Store(String),
    Contended,
}

pub(super) async fn finish(
    storage: &ProjectReads,
    feed: &Feed,
    binding: &RunBinding,
    run_id: &str,
) -> Result<Finished, FinishError> {
    let ingress = format!("phase-outcome:{}:{run_id}", binding.id);
    let Some(tool) = prepare(storage, binding, run_id)
        .await
        .map_err(FinishError::Store)?
    else {
        return Ok(Finished::Superseded);
    };
    let missing_verdict = verdict_state(&tool);
    let card = tool.card;
    let snapshot =
        json!({"stages":card.stages,"stageHistory":card.stage_history,"metadata":card.metadata});
    let Some(pending) = pending_phase_outcome(&tool.phases, &snapshot) else {
        return Ok(Finished::NoReport);
    };
    let (report, valid) = if pending.exit_tool == Some("submit_plan") {
        (&card.metadata["phaseExit"], true)
    } else {
        let report = &card.metadata["phaseOutcome"];
        (
            report,
            report["source"] == "reported"
                && report["outcome"] == pending.outcome
                && report["to"] == pending.to,
        )
    };
    if report["bindingId"] != binding.id || report["runId"] != run_id {
        return Ok(Finished::NoReport);
    }
    if !valid || report["boardRevision"] != tool.board_revision {
        return Ok(Finished::Superseded);
    }
    if pending.exit_tool == Some("submit_plan") && card.metadata["scopeSplit"] == true {
        return Ok(Finished::Accepted);
    }
    let Some(target) = tool.phases.get(pending.to) else {
        return Ok(Finished::Superseded);
    };
    if missing_verdict && !(target["kind"] == "resting" || pending.to == "canceled") {
        return Ok(Finished::Superseded);
    }
    let runner = (target["kind"] == "working").then_some(&target["runner"]);
    if runner.is_some_and(|runner| !supported_runner(runner)) {
        return Ok(Finished::Superseded);
    }
    let request = Move {
        org: &card.org,
        project: &card.project,
        actor: &format!("agent:{}", binding.id),
        card: &card.id,
        board: &card.board,
        board_id: &tool.board_id,
        board_revision: tool.board_revision,
        stage: pending.to,
        expected: i64::from(card.revision),
        ingress: &ingress,
        cause: "phase_outcome",
        reenter: false,
        runner,
        headers: None,
    };
    let result = commit_with_binding(&storage.pool, &request, Some(&binding.id), |from| {
        Some(
            if from == tool.current && allows_destination(&tool.phases[from], pending.to) {
                Allowance::Allowed
            } else {
                Allowance::Outside
            },
        )
    })
    .await
    .map_err(|error| FinishError::Store(error.to_string()))?;
    match result {
        Outcome::Evaluated {
            result, changed, ..
        } if result["status"] == "accepted" => {
            if changed {
                feed.touch(&card.project);
                feed.announce_move(&card.project, result);
            }
            Ok(Finished::Accepted)
        }
        Outcome::Evaluated { result, .. } if result["code"] == "stale" => {
            Err(FinishError::Contended)
        }
        Outcome::Replay(result) => Ok(receipt_outcome(&result)),
        _ => Ok(Finished::Superseded),
    }
}

fn verdict_state(tool: &OutcomeTool) -> bool {
    let head = tool.card.metadata["pullRequestHeadSha"]
        .as_str()
        .filter(|head| !head.trim().is_empty());
    let Some(head) = head else {
        return false;
    };
    let requires_verdict = tool.phases[&tool.current]["tools"]
        .as_array()
        .is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool == "factory_record_review_verdict")
        });
    requires_verdict
        && tool.card.metadata["reviewedHeadSha"]
            .as_str()
            .is_none_or(|reviewed| !reviewed.eq_ignore_ascii_case(head))
}

fn receipt_outcome(receipt: &Value) -> Finished {
    if receipt["status"] == "accepted" {
        Finished::Accepted
    } else {
        Finished::Superseded
    }
}

pub(super) async fn phase_outcome_recorded(
    storage: &ProjectReads,
    org: &str,
    project: &str,
    ingress: &str,
) -> Result<Option<Finished>, FinishError> {
    let mut conn = storage
        .pool
        .acquire()
        .await
        .map_err(|error| FinishError::Store(error.to_string()))?;
    replay(&mut conn, org, project, ingress)
        .await
        .map(|receipt| receipt.as_ref().map(receipt_outcome))
        .map_err(|error| FinishError::Store(error.to_string()))
}

#[cfg(test)]
#[path = "run-outcome-tests.rs"]
mod tests;

#[cfg(test)]
#[path = "run-outcome-contract-tests.rs"]
mod contract_tests;
