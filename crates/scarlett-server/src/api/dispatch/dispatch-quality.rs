use super::*;
use scarlett_core::controller_action::ControllerAction as Action;
use retry_evidence::HoldoutFailure;

#[derive(Default, sqlx::FromRow)]
struct Signals {
    oscillation: bool,
    unavailable: bool,
    clause: Option<String>,
}

pub(super) async fn oscillating(tx: &mut Tx<'_>, attempt: &Attempt<'_>, run: &KickoffRun) -> Result<bool, Error> {
    Ok(signals(tx, attempt, run).await?.oscillation)
}

async fn signals(tx: &mut Tx<'_>, attempt: &Attempt<'_>, run: &KickoffRun) -> Result<Signals, Error> {
    Ok(sqlx::query_as("WITH observations AS (
        SELECT repository, package, sensor, generation, clause, passed, measured_at, request_id
        FROM factory_gate_observations WHERE org_id=$1 AND project_id=$2 AND task_id=$3::uuid
        AND (generation<$4 OR (generation=$4 AND worker_id=$5))
    ), latest AS (
        SELECT DISTINCT ON(repository,package,sensor,generation) repository,package,sensor,generation,passed
        FROM observations WHERE sensor LIKE 'test:%' OR sensor LIKE 'contract:%' OR sensor LIKE 'regression:%'
        ORDER BY repository,package,sensor,generation,measured_at DESC,request_id DESC
    ), changes AS (
        SELECT *,lag(passed) OVER (PARTITION BY repository,package,sensor ORDER BY generation) AS previous FROM latest
    ) SELECT EXISTS(SELECT 1 FROM changes GROUP BY repository,package,sensor
            HAVING max(generation)=$4 AND count(*) FILTER (WHERE previous<>passed)>=2) AS oscillation,
        EXISTS(SELECT 1 FROM observations WHERE generation=$4 AND sensor='verifier_unavailable' AND NOT passed) AS unavailable,
        (SELECT clause FROM observations WHERE generation=$4 AND NOT passed AND clause IS NOT NULL
            ORDER BY measured_at DESC,clause LIMIT 1) AS clause")
        .bind(&run.run.org_id).bind(&run.run.factory_project_id).bind(&attempt.record.id)
        .bind(native_generation(&run.run)).bind(run.run.owner_id.as_deref()).fetch_one(&mut **tx).await?)
}

struct Response<'a> {
    action: Action,
    cause: &'static str,
    clause: Option<&'a str>,
}

fn response<'a>(end: &RunEnd<'_>, signals: &'a Signals, miss: Option<&'a HoldoutFailure>, terminal: bool) -> Response<'a> {
    let clause = miss.map(|m| m.clause.as_str()).or(signals.clause.as_deref());
    let (cause, action) = if end.allowance_spent {
        ("budget_exhausted", Action::RequestBudgetApproval)
    } else if signals.oscillation {
        ("test_oscillation", Action::ShrinkOrChangeApproach)
    } else if signals.unavailable {
        ("verifier_unavailable", Action::SwitchVerificationStrategy)
    } else if miss.is_some() {
        ("holdout_failed", if terminal { Action::Escalate } else { Action::PromoteAndReturn })
    } else if let Some(class) = end.failure {
        let action = Action::for_failure(class);
        (class.code(), if terminal && matches!(action, Action::RepairClause | Action::RetryAnotherLane) { Action::Escalate } else { action })
    } else {
        ("unclassified", Action::InspectFailure)
    };
    Response { action, cause, clause }
}

async fn persist_action(tx: &mut Tx<'_>, attempt: &Attempt<'_>, run: &KickoffRun, plan: &Response<'_>, terminal: bool) -> Result<(), Error> {
    sqlx::query("INSERT INTO factory_quality_actions
        (org_id,project_id,run_id,work_item_id,task_id,attempt,cause,action,clause,cost_usd,terminal,occurred_at,generation)
        SELECT org_id,factory_project_id,run_id,work_item_id,$4::uuid,attempt,$5,$6::jsonb #>> '{}',$7,cost_usd,$8,at,$9
        FROM scarlett.event WHERE org_id=$1 AND factory_project_id=$2 AND run_id=$3 AND kind='run_end'
        ON CONFLICT DO NOTHING")
        .bind(&run.run.org_id).bind(&run.run.factory_project_id).bind(&run.run.kickoff_id)
        .bind(&attempt.record.id).bind(plan.cause).bind(sqlx::types::Json(plan.action)).bind(plan.clause)
        .bind(terminal).bind(native_generation(&run.run)).execute(&mut **tx).await?;
    if matches!(plan.action, Action::OpenContractDecision | Action::RequestBudgetApproval | Action::ReconsiderOutcome | Action::ShrinkOrChangeApproach) {
        sqlx::query("UPDATE factory_board_items SET metadata=COALESCE(metadata,'{}'::jsonb) ||
            jsonb_build_object('qualityDecision',jsonb_build_object('status','needs-owner','runId',$4::text,
                'cause',$5::text,'nextAction',$6::jsonb,'clause',$7::text)),updated_at=now()
            WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
            .bind(&run.run.org_id).bind(&run.run.factory_project_id).bind(&run.run.work_item_id)
            .bind(&run.run.kickoff_id).bind(plan.cause).bind(sqlx::types::Json(plan.action)).bind(plan.clause)
            .execute(&mut **tx).await?;
    }
    Ok(())
}

impl Attempt<'_> {
    pub(super) async fn settle_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        receipt: &RunCompletion,
        now: i64,
        observability_enabled: bool,
    ) -> Result<Recovery, Error> {
        if !self.owns_native_owner(run)
            || run.run.owner_id.as_deref() != Some(receipt.owner_id.as_str())
            || !is_open(run)
        {
            return Err(Error::OwnershipLost);
        }
        lock_settling_binding(tx, run).await?;
        let usage =
            telemetry_settlement::settle(tx, &run.run, run.attempt, receipt, observability_enabled)
                .await?;
        scarlett_runtime::events::record_run_history(
            tx,
            &run.run,
            receipt.at_ms,
            Some((history_reason(receipt.end().outcome), usage)),
        )
        .await?;
        if !scarlett_runtime::events::delete_run_completion(tx, &run.run.kickoff_id).await? {
            return Err(Error::OwnershipLost);
        }
        let end = receipt.end();
        apply_end(tx, run, run.attempt, receipt.at_ms, &end).await?;
        if retire_stopped_run(tx, run).await? {
            return Ok(Recovery::Settled);
        }
        if end.outcome == RunOutcome::Complete {
            return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
        }
        if end.outcome == RunOutcome::Error && published(tx, run).await? {
            return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
        }
        let code = if end.allowance_spent {
            FailureCode::RunAllowanceSpent
        } else {
            FailureCode::RunFailed
        };
        let holdout = if end.outcome == RunOutcome::Error && !end.allowance_spent {
            retry_evidence::holdout_failure(tx, self, run).await?
        } else {
            None
        };
        let signals = if end.outcome == RunOutcome::Error {
            signals(tx, self, run).await?
        } else {
            Signals::default()
        };
        let repeated = holdout.as_ref().is_some_and(|miss| miss.repeated);
        let tier = if end.outcome == RunOutcome::Error && !end.allowance_spent {
            retry_evidence::attempted_tier(tx, run).await?
        } else {
            None
        };
        let is_mid_work = tier.as_deref() == Some("mid")
            && !matches!(run.run.role.as_str(), "review" | "reviewer" | "triage");
        let remediated = if !signals.oscillation && (is_mid_work || end.failure == Some(FailureClass::EnvFailure))
            && let Some(class @ (FailureClass::FlakyTest | FailureClass::EnvFailure)) = end.failure
            && !is_terminal_failure(run.attempt, code)
            && !self.manual_consent_consumed(tx).await?
        {
            retry_evidence::file_environment_improvement(tx, run, class).await?
        } else {
            false
        };
        let escalates = match tier.as_deref() {
            Some("cheap") => repeated,
            Some("mid") => is_mid_work && !remediated,
            _ => false,
        };
        let terminal = end.outcome == RunOutcome::Interrupted
            || signals.oscillation || end.allowance_spent
            || matches!(end.failure, Some(FailureClass::ContractAmbiguous | FailureClass::ContractWrong | FailureClass::HypothesisRefuted))
            || self.manual_consent_consumed(tx).await?
            || is_terminal_failure(run.attempt, code)
            || (repeated && !escalates && !remediated);
        let plan = response(&end, &signals, holdout.as_ref(), terminal);
        if end.outcome == RunOutcome::Error {
            persist_action(tx, self, run, &plan, terminal).await?;
        }
        let message = if end.outcome == RunOutcome::Interrupted {
            RUN_STOPPED
        } else if let Some(miss) = holdout.as_ref() {
            &miss.clause
        } else if signals.oscillation || plan.action == Action::OpenContractDecision {
            plan.action.instruction()
        } else {
            code.metadata().label
        };
        if (terminal || escalates) && end.outcome == RunOutcome::Error && !end.allowance_spent {
            retry_evidence::record_escalation(tx, self, run, end.failure, holdout.as_ref(), signals.oscillation).await?;
        }
        self.acknowledge_failure(tx, run.attempt, now, terminal, code, message)
            .await
    }

    pub(super) async fn settle_without_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        now: i64,
        unknown_reason: &str,
        message: &str,
        interrupted: bool,
    ) -> Result<Recovery, Error> {
        let attempt = run.attempt;
        let native = self.owns_native_owner(run);
        if native {
            if run.closed_at.is_some() && phase_move_committed(tx, &run.run).await? {
                return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
            }
            lock_settling_binding(tx, run).await?;
        }
        let outcome = if native && interrupted && is_open(run) {
            let end = bare_end(RunOutcome::Interrupted);
            record_unmetered_end(tx, run, now, history_reason(end.outcome)).await?;
            apply_end(tx, run, attempt, now, &end).await?;
            Some(end.outcome)
        } else {
            recover_without_receipt(tx, run, now, native).await?
        };
        if native {
            if outcome.is_none() && is_open(run) {
                record_unmetered_end(tx, run, now, unknown_reason).await?;
                runs::detach_unknown_kickoff(tx, run, now).await?;
                scarlett_runtime::events::audit_unknown_run_end(
                    tx,
                    &event_run(&run.run, attempt),
                    now,
                )
                .await?;
            }
            if retire_stopped_run(tx, run).await? {
                return Ok(Recovery::Settled);
            }
        }
        match outcome {
            Some(RunOutcome::Complete) if native => {
                Ok(Recovery::Complete(run.run.kickoff_id.clone()))
            }
            Some(RunOutcome::Complete) => Ok(Recovery::OlderComplete),
            Some(RunOutcome::Error) | None
                if native && !interrupted && published(tx, run).await? =>
            {
                Ok(Recovery::Complete(run.run.kickoff_id.clone()))
            }
            Some(RunOutcome::Interrupted) => {
                self.acknowledge_run_failure(tx, attempt, now, true, RUN_STOPPED)
                    .await
            }
            Some(_)
                if terminal_failure(attempt)
                    || attempt == self.record.attempts
                    || self.manual_consent_consumed(tx).await? =>
            {
                self.acknowledge_run_failure(tx, attempt, now, terminal_failure(attempt), message)
                    .await
            }
            Some(_) => Ok(Recovery::Start),
            None => {
                self.acknowledge_run_failure(tx, attempt, now, true, message)
                    .await
            }
        }
    }
}

async fn phase_move_committed(tx: &mut Tx<'_>, run: &FactoryOpenRun) -> Result<bool, sqlx::Error> {
    let ingress = format!("phase-outcome:{}:{}", run.binding_id, run.kickoff_id);
    let receipt = super::super::super::work_item_transition_store::replay(
        tx,
        &run.org_id,
        &run.factory_project_id,
        &ingress,
    )
    .await?;
    Ok(receipt.is_some_and(|r| r["status"] == "accepted" && r["itemId"] == run.work_item_id))
}

pub(super) async fn published(tx: &mut Tx<'_>, run: &KickoffRun) -> Result<bool, sqlx::Error> {
    let run = &run.run;
    let published = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_items
             WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3
               AND metadata->>'pullRequestRunId'=$4 AND metadata->'phaseOutcome'->>'runId'=$4)",
    )
    .bind(&run.org_id)
    .bind(&run.factory_project_id)
    .bind(&run.work_item_id)
    .bind(&run.kickoff_id)
    .fetch_one(&mut **tx)
    .await?;
    if published {
        tracing::warn!(kickoff = %run.kickoff_id, "run failed after publishing; its card moves on");
    }
    Ok(published)
}
