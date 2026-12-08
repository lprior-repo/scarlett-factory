//! The goal judge step for one settled turn, from `evaluateGoal` and the
//! built-in goal scorer in `@mastra/core`.
//!
//! [`goal_step`] applies the skip guards, the run budget and the judge call with
//! its completion deadline, and reports what the judge said as a [`JudgeOutcome`].
//! The caller re-reads the stored goal and then calls
//! [`judged_verdict`](mastra_contracts::goal_verdict::judged_verdict) with the
//! outcome to decide what to persist.

use std::time::{Duration, Instant};

use mastra_contracts::goal::{
    AgentGoalSettings, AnalyzeOutput, GOAL_SCORER_ID, GoalRecord, GoalStatus, build_judge_prompt,
    decision_score, is_working_memory_tool, resolve_effective_settings,
};
use mastra_contracts::goal_verdict::{JudgeOutcome, ScorerOutcome, Verdict, budget_guard};

use crate::FactoryError;

/// The completion scorers' default deadline (`runCompletionScorers`, 600 s).
pub const JUDGE_DEADLINE: Duration = Duration::from_millis(600_000);

const SCORER_NAME: &str = "Goal (LLM)";
const SCORER_THREW: &str = "Scorer threw an error: ";
const SCORER_TIMED_OUT: &str = "Scorer did not finish before the completion timeout";

/// Sends the judge's instructions and prompt to a model, returning the reply text.
pub trait GoalJudge {
    fn analyze(
        &self,
        model_id: &str,
        instructions: &str,
        prompt: &[u16],
    ) -> impl Future<Output = Result<String, FactoryError>> + Send;
}

/// What the settled turn reports, as `evaluateGoal` reads it.
pub struct StepFacts<'a> {
    /// The turn ended in an error step.
    pub step_errored: bool,
    /// The goal is configured on the agent.
    pub goal_configured: bool,
    /// A background task is still running.
    pub background_pending: bool,
    /// The turn continued a previous one.
    pub continued: bool,
    /// Names of the tools this turn called.
    pub tool_names: &'a [&'a str],
    /// The latest assistant message text.
    pub output: &'a str,
    /// The latest user message and how many assistant steps followed it.
    pub latest_user: Option<(&'a str, usize)>,
}

/// The result of one goal step.
#[derive(Debug, Clone, PartialEq)]
pub enum GoalStep {
    /// No judgment: a guard skipped the step.
    Skip,
    /// The run budget is spent; the caller persists the paused record.
    Budget(Verdict),
    /// The judge ran; the caller applies [`judged_verdict`](mastra_contracts::goal_verdict::judged_verdict).
    Judged(JudgeOutcome),
}

/// Runs the goal step for one settled turn.
///
/// `deadline` bounds the judge call; production passes [`JUDGE_DEADLINE`].
pub async fn goal_step<J: GoalJudge + Sync>(
    record: &GoalRecord,
    agent: &AgentGoalSettings,
    facts: &StepFacts<'_>,
    judge: &J,
    now_ms: i64,
    deadline: Duration,
) -> GoalStep {
    if facts.step_errored
        || !facts.goal_configured
        || facts.background_pending
        || facts.continued
        || record.status != GoalStatus::Active
    {
        return GoalStep::Skip;
    }
    if !facts.tool_names.is_empty()
        && facts
            .tool_names
            .iter()
            .all(|name| is_working_memory_tool(name))
    {
        return GoalStep::Skip;
    }
    if let Some(verdict) = budget_guard(record, agent, now_ms) {
        return GoalStep::Budget(verdict);
    }
    let effective = resolve_effective_settings(record, agent);
    let Some(model_id) = effective.judge_model_id.as_deref() else {
        return GoalStep::Skip;
    };
    let prompt = build_judge_prompt(&record.objective, facts.output, facts.latest_user);
    let started = Instant::now();
    let attempt =
        tokio::time::timeout(deadline, judge.analyze(model_id, &effective.prompt, &prompt)).await;
    let duration = elapsed_ms(started);
    let (scorer, timed_out) = match attempt {
        Err(_elapsed) => (timed_out_scorer(duration), true),
        Ok(Err(error)) => (threw_scorer(&error.to_string(), duration), false),
        Ok(Ok(text)) => (judged_scorer(&text, duration), false),
    };
    GoalStep::Judged(JudgeOutcome {
        complete: scorer.passed,
        completion_reason: scorer.reason.clone(),
        scorers: vec![scorer],
        total_duration: duration,
        timed_out,
    })
}

fn judged_scorer(text: &str, duration: u64) -> ScorerOutcome {
    match serde_json::from_str::<AnalyzeOutput>(text) {
        Ok(output) => {
            let score = decision_score(Some(output.decision));
            ScorerOutcome {
                score,
                passed: score >= 1.0,
                reason: Some(output.reason),
                scorer_id: GOAL_SCORER_ID.to_owned(),
                scorer_name: SCORER_NAME.to_owned(),
                duration,
                errored: false,
            }
        }
        Err(error) => threw_scorer(&error.to_string(), duration),
    }
}

/// A judge failure: the scorer runs to a zero score, not an errored scorer.
fn threw_scorer(message: &str, duration: u64) -> ScorerOutcome {
    ScorerOutcome {
        score: 0.0,
        passed: false,
        reason: Some(format!("{SCORER_THREW}{message}")),
        scorer_id: GOAL_SCORER_ID.to_owned(),
        scorer_name: SCORER_NAME.to_owned(),
        duration,
        errored: false,
    }
}

fn timed_out_scorer(duration: u64) -> ScorerOutcome {
    ScorerOutcome {
        score: 0.0,
        passed: false,
        reason: Some(SCORER_TIMED_OUT.to_owned()),
        scorer_id: GOAL_SCORER_ID.to_owned(),
        scorer_name: SCORER_NAME.to_owned(),
        duration,
        errored: true,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}
