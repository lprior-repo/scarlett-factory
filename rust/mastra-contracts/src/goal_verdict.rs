//! Pure goal verdict transitions: the pre-judge budget guard and the judged
//! outcome, with the record update and `goal` chunk payload each produces.
//! No I/O; the caller persists `Verdict::record` and emits the payload.
use crate::goal::{
    AgentGoalSettings, Field, GoalRecord, GoalStatus, budget_paused_reason, is_waiting_score,
    resolve_effective_settings,
};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScorerOutcome {
    pub score: f64,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub scorer_id: String,
    pub scorer_name: String,
    pub duration: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub errored: bool,
}

/// What the completion scorers reported for one settled iteration.
#[derive(Debug, Clone, PartialEq)]
pub struct JudgeOutcome {
    pub complete: bool,
    pub completion_reason: Option<String>,
    pub scorers: Vec<ScorerOutcome>,
    pub total_duration: u64,
    pub timed_out: bool,
}

/// The `goal` chunk payload; field names match the original camelCase keys.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalEvaluationPayload {
    pub objective: String,
    pub iteration: u64,
    pub max_runs: u64,
    pub passed: bool,
    pub status: GoalStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
    /// Present only on judged verdicts; the budget guard omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_failed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for_user: Option<bool>,
    pub results: Vec<ScorerOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub duration: u64,
    pub timed_out: bool,
    pub max_runs_reached: bool,
    pub suppress_feedback: bool,
    /// Absent on the in-flight `pending` chunk, which the original omits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub should_continue: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// The record to persist in place of the one read before judging.
    pub record: GoalRecord,
    pub payload: GoalEvaluationPayload,
    /// Text of the `goal-judge` signal when the loop continues.
    pub continuation: Option<String>,
}

/// Pre-judge guard: when the budget is already spent, park the objective unjudged.
pub fn budget_guard(
    record: &GoalRecord,
    agent: &AgentGoalSettings,
    now_ms: i64,
) -> Option<Verdict> {
    let effective = resolve_effective_settings(record, agent);
    if record.runs_used < effective.max_runs {
        return None;
    }
    let reason = budget_paused_reason(effective.max_runs);
    let mut parked = record.clone();
    parked.status = GoalStatus::Paused;
    parked.paused_reason = Field::Value(reason.clone());
    parked.updated_at = now_ms;
    let payload = GoalEvaluationPayload {
        objective: record.objective.clone(),
        iteration: record.runs_used,
        max_runs: effective.max_runs,
        passed: false,
        status: GoalStatus::Paused,
        paused_reason: Some(reason.clone()),
        judge_failed: None,
        waiting_for_user: None,
        results: Vec::new(),
        reason: Some(reason),
        duration: 0,
        timed_out: false,
        max_runs_reached: true,
        suppress_feedback: false,
        should_continue: Some(false),
        pending: None,
    };
    Some(Verdict {
        record: parked,
        payload,
        continuation: None,
    })
}

/// Verdict over a judged iteration. `current` is the record re-read after judging.
/// Returns `None` when the objective was superseded meanwhile (not active, or a
/// different id, objective or start time): the caller then drops the result.
pub fn judged_verdict(
    record: &GoalRecord,
    current: &GoalRecord,
    agent: &AgentGoalSettings,
    judge: &JudgeOutcome,
    now_ms: i64,
) -> Option<Verdict> {
    if current.status != GoalStatus::Active
        || current.id != record.id
        || current.objective != record.objective
        || current.started_at != record.started_at
    {
        return None;
    }
    let errored = judge.scorers.iter().find(|scorer| scorer.errored);
    let judge_failed = errored.is_some();
    let waiting = !judge_failed
        && !judge.complete
        && judge
            .scorers
            .iter()
            .any(|scorer| is_waiting_score(&scorer.scorer_id, scorer.score));
    let max_runs = resolve_effective_settings(current, agent).max_runs;
    let runs_used = if judge_failed {
        current.runs_used
    } else {
        current.runs_used + 1
    };
    let max_runs_reached = runs_used >= max_runs;
    let mut status = current.status;
    let mut paused_reason: Option<String> = None;
    if let Some(scorer) = errored {
        status = GoalStatus::Paused;
        paused_reason = scorer.reason.clone();
    } else if judge.complete {
        status = GoalStatus::Done;
    } else if max_runs_reached && !waiting {
        status = GoalStatus::Paused;
        paused_reason = Some(budget_paused_reason(max_runs));
    }
    let mut updated = current.clone();
    updated.runs_used = runs_used;
    updated.status = status;
    updated.paused_reason = match paused_reason.clone() {
        Some(reason) if status == GoalStatus::Paused => Field::Value(reason),
        _ => Field::Absent,
    };
    updated.updated_at = now_ms;
    let should_continue = !judge.complete && !waiting && !judge_failed && !max_runs_reached;
    let reason = if status == GoalStatus::Paused {
        paused_reason.clone()
    } else {
        judge.completion_reason.clone()
    };
    let continuation = if should_continue {
        let feedback = judge
            .completion_reason
            .as_deref()
            .unwrap_or("The goal is not yet complete.");
        Some(format!(
            "[Goal attempt {runs_used}/{max_runs}] The goal is not yet complete. Judge feedback: {feedback}\n\nContinue working toward the goal: {}",
            record.objective
        ))
    } else {
        None
    };
    let payload = GoalEvaluationPayload {
        objective: record.objective.clone(),
        iteration: runs_used,
        max_runs,
        passed: judge.complete,
        status,
        paused_reason,
        judge_failed: Some(judge_failed),
        waiting_for_user: Some(waiting),
        results: judge.scorers.clone(),
        reason,
        duration: judge.total_duration,
        timed_out: judge.timed_out,
        max_runs_reached,
        suppress_feedback: false,
        should_continue: Some(should_continue),
        pending: None,
    };
    Some(Verdict {
        record: updated,
        payload,
        continuation,
    })
}

/// The `goal` chunk emitted while a judge run is in flight.
pub fn pending_payload(record: &GoalRecord, agent: &AgentGoalSettings) -> GoalEvaluationPayload {
    GoalEvaluationPayload {
        objective: record.objective.clone(),
        iteration: record.runs_used + 1,
        max_runs: resolve_effective_settings(record, agent).max_runs,
        passed: false,
        status: record.status,
        paused_reason: None,
        judge_failed: None,
        waiting_for_user: None,
        results: Vec::new(),
        reason: None,
        duration: 0,
        timed_out: false,
        max_runs_reached: false,
        suppress_feedback: true,
        should_continue: None,
        pending: Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goal::{DEFAULT_GOAL_JUDGE_PROMPT, GOAL_SCORE_WAITING, GOAL_SCORER_ID};

    fn record(runs_used: u64) -> GoalRecord {
        GoalRecord {
            id: "g1".into(),
            objective: "ship it".into(),
            status: GoalStatus::Active,
            runs_used,
            active_duration_ms: Field::Absent,
            started_at: 7,
            updated_at: 7,
            max_runs: Field::Value(3),
            judge_model_id: Field::Absent,
            prompt: Field::Absent,
            paused_reason: Field::Absent,
            extra: Default::default(),
        }
    }

    fn scorer(id: &str, score: f64, errored: bool, reason: &str) -> ScorerOutcome {
        ScorerOutcome {
            score,
            passed: score == 1.0,
            reason: Some(reason.into()),
            scorer_id: id.into(),
            scorer_name: "Goal (LLM)".into(),
            duration: 4,
            errored,
        }
    }

    fn judge(complete: bool, scorers: Vec<ScorerOutcome>) -> JudgeOutcome {
        JudgeOutcome {
            complete,
            completion_reason: Some("needs tests".into()),
            scorers,
            total_duration: 9,
            timed_out: false,
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn budget_guard_parks_only_when_spent() -> TestResult {
        let agent = AgentGoalSettings::default();
        assert!(budget_guard(&record(2), &agent, 9).is_none());
        let parked = budget_guard(&record(3), &agent, 9).ok_or("spent budget parks")?;
        assert_eq!(parked.record.status, GoalStatus::Paused);
        assert_eq!(parked.record.updated_at, 9);
        assert_eq!(parked.payload.iteration, 3);
        assert_eq!(parked.payload.should_continue, Some(false));
        assert!(parked.payload.judge_failed.is_none());
        assert!(parked.continuation.is_none());
        Ok(())
    }

    #[test]
    fn complete_judgment_marks_done_and_counts_the_run() -> TestResult {
        let rec = record(0);
        let verdict = judged_verdict(
            &rec,
            &rec,
            &AgentGoalSettings::default(),
            &judge(true, vec![]),
            9,
        )
        .ok_or("not superseded")?;
        assert_eq!(verdict.record.status, GoalStatus::Done);
        assert_eq!(verdict.record.runs_used, 1);
        assert_eq!(verdict.payload.reason.as_deref(), Some("needs tests"));
        assert!(verdict.payload.passed);
        assert_eq!(verdict.payload.should_continue, Some(false));
        assert!(verdict.continuation.is_none());
        Ok(())
    }

    #[test]
    fn judge_error_pauses_without_spending_a_run() -> TestResult {
        let rec = record(1);
        let outcome = judge(
            false,
            vec![scorer(
                GOAL_SCORER_ID,
                0.0,
                true,
                "Scorer threw an error: boom",
            )],
        );
        let verdict = judged_verdict(&rec, &rec, &AgentGoalSettings::default(), &outcome, 9)
            .ok_or("not superseded")?;
        assert_eq!(verdict.record.status, GoalStatus::Paused);
        assert_eq!(verdict.record.runs_used, 1);
        assert_eq!(
            verdict.record.paused_reason.get().map(String::as_str),
            Some("Scorer threw an error: boom")
        );
        assert_eq!(verdict.payload.judge_failed, Some(true));
        assert_eq!(verdict.payload.should_continue, Some(false));
        Ok(())
    }

    #[test]
    fn explicit_waiting_checkpoint_keeps_the_objective_active() -> TestResult {
        let rec = record(0);
        let outcome = judge(
            false,
            vec![scorer(GOAL_SCORER_ID, 0.5, false, "needs a human")],
        );
        let verdict = judged_verdict(&rec, &rec, &AgentGoalSettings::default(), &outcome, 9)
            .ok_or("not superseded")?;
        assert_eq!(verdict.record.status, GoalStatus::Active);
        assert_eq!(verdict.record.runs_used, 1);
        assert_eq!(verdict.payload.waiting_for_user, Some(true));
        assert_eq!(verdict.payload.should_continue, Some(false));
        assert!(verdict.continuation.is_none());
        Ok(())
    }

    #[test]
    fn incomplete_judgment_continues_with_attempt_feedback() -> TestResult {
        let rec = record(1);
        let outcome = judge(false, vec![scorer(GOAL_SCORER_ID, 0.0, false, "x")]);
        let verdict = judged_verdict(&rec, &rec, &AgentGoalSettings::default(), &outcome, 9)
            .ok_or("not superseded")?;
        assert_eq!(verdict.payload.should_continue, Some(true));
        assert_eq!(
            verdict.continuation.as_deref(),
            Some(
                "[Goal attempt 2/3] The goal is not yet complete. Judge feedback: needs tests\n\nContinue working toward the goal: ship it"
            )
        );
        Ok(())
    }

    #[test]
    fn exhausting_the_budget_pauses_with_budget_reason() -> TestResult {
        let rec = record(2);
        let outcome = judge(false, vec![scorer(GOAL_SCORER_ID, 0.0, false, "x")]);
        let verdict = judged_verdict(&rec, &rec, &AgentGoalSettings::default(), &outcome, 9)
            .ok_or("not superseded")?;
        assert_eq!(verdict.record.status, GoalStatus::Paused);
        assert!(verdict.payload.max_runs_reached);
        assert_eq!(verdict.payload.should_continue, Some(false));
        assert_eq!(verdict.payload.paused_reason, Some(budget_paused_reason(3)));
        Ok(())
    }

    #[test]
    fn superseded_objective_is_dropped() {
        let rec = record(0);
        let mut current = rec.clone();
        current.objective = "something else".into();
        let outcome = judge(true, vec![]);
        assert!(
            judged_verdict(&rec, &current, &AgentGoalSettings::default(), &outcome, 9).is_none()
        );
    }

    #[test]
    fn pending_chunk_omits_verdict_keys() -> TestResult {
        let payload = pending_payload(&record(1), &AgentGoalSettings::default());
        let json = serde_json::to_value(&payload)?;
        assert_eq!(json["pending"], true);
        assert_eq!(json["suppressFeedback"], true);
        assert_eq!(json["iteration"], 2);
        assert!(json.get("shouldContinue").is_none());
        Ok(())
    }

    #[test]
    fn constants_match_the_original_fixture() -> TestResult {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../parity/goal_vectors.json"))?;
        assert_eq!(fixture["GOAL_SCORE_WAITING"], GOAL_SCORE_WAITING);
        assert_eq!(fixture["GOAL_SCORER_ID"], GOAL_SCORER_ID);
        assert_eq!(
            fixture["DEFAULT_GOAL_JUDGE_PROMPT"],
            DEFAULT_GOAL_JUDGE_PROMPT
        );
        let cases = fixture["budget_reason"].as_array().ok_or("budget cases")?;
        for case in cases {
            let max_runs = case["maxRuns"].as_u64().ok_or("maxRuns")?;
            assert_eq!(budget_paused_reason(max_runs), case["reason"]);
        }
        Ok(())
    }
}
