use std::time::{Duration, Instant};

use scarlett_core::contracts::goal::{
    AgentGoalSettings, AnalyzeOutput, GOAL_SCORER_ID, GoalRecord, GoalStatus, build_judge_prompt,
    decision_score, is_working_memory_tool, resolve_effective_settings,
};
use scarlett_core::contracts::goal_verdict::{JudgeOutcome, ScorerOutcome, Verdict, budget_guard};

use crate::turn::FactoryError;

pub const JUDGE_DEADLINE: Duration = Duration::from_millis(600_000);

const SCORER_NAME: &str = "Goal (LLM)";
const SCORER_THREW: &str = "Scorer threw an error: ";
const SCORER_TIMED_OUT: &str = "Scorer did not finish before the completion timeout";

pub trait GoalJudge {
    fn analyze(
        &self,
        model_id: &str,
        instructions: &str,
        prompt: &[u16],
    ) -> impl Future<Output = Result<String, FactoryError>> + Send;
}

pub struct SettledTurn<'a> {
    pub goal_configured: bool,
    pub background_pending: bool,
    pub continued: bool,
    pub prompt: &'a str,
    pub text: &'a str,
    pub tool_names: &'a [&'a str],
    pub steps: usize,
}

pub fn settled_step_facts(turn: SettledTurn<'_>) -> StepFacts<'_> {
    StepFacts {
        step_errored: false,
        goal_configured: turn.goal_configured,
        background_pending: turn.background_pending,
        continued: turn.continued,
        tool_names: turn.tool_names,
        output: turn.text,
        latest_user: Some((turn.prompt, turn.steps)),
    }
}

pub struct StepFacts<'a> {
    pub step_errored: bool,
    pub goal_configured: bool,
    pub background_pending: bool,
    pub continued: bool,
    pub tool_names: &'a [&'a str],
    pub output: &'a str,
    pub latest_user: Option<(&'a str, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GoalStep {
    Skip,
    Budget(Box<Verdict>),
    Judged(JudgeOutcome),
}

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
        return GoalStep::Budget(Box::new(verdict));
    }
    let effective = resolve_effective_settings(record, agent);
    let Some(model_id) = effective.judge_model_id.as_deref() else {
        return GoalStep::Skip;
    };
    let prompt = build_judge_prompt(&record.objective, facts.output, facts.latest_user);
    let started = Instant::now();
    let attempt = tokio::time::timeout(
        deadline,
        judge.analyze(model_id, &effective.prompt, &prompt),
    )
    .await;
    let duration = elapsed_ms(started);
    let (scorer, timed_out) = match attempt {
        Err(_elapsed) => (timed_out_scorer(duration), true),
        Ok(Err(error)) => (threw_scorer(&error.to_string(), duration, true), false),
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
        Err(error) => threw_scorer(&error.to_string(), duration, false),
    }
}

fn threw_scorer(message: &str, duration: u64, errored: bool) -> ScorerOutcome {
    ScorerOutcome {
        score: 0.0,
        passed: false,
        reason: Some(format!("{SCORER_THREW}{message}")),
        scorer_id: GOAL_SCORER_ID.to_owned(),
        scorer_name: SCORER_NAME.to_owned(),
        duration,
        errored,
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

#[cfg(test)]
mod settled_facts_tests {
    use super::*;

    #[test]
    fn settled_turn_reports_its_prompt_steps_and_output() {
        let facts = settled_step_facts(SettledTurn {
            goal_configured: true,
            background_pending: false,
            continued: true,
            prompt: "ship it",
            text: "done",
            tool_names: &["bash"],
            steps: 2,
        });
        assert!(!facts.step_errored);
        assert!(facts.goal_configured && facts.continued && !facts.background_pending);
        assert_eq!(facts.latest_user, Some(("ship it", 2)));
        assert_eq!(facts.output, "done");
        assert_eq!(facts.tool_names, &["bash"]);
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use scarlett_core::contracts::goal::Field;

    use super::*;

    type TestResult = Result<(), Box<dyn Error>>;

    enum Reply {
        Text(&'static str),
        Fail(&'static str),
        Hang,
    }

    struct FakeJudge {
        reply: Reply,
        calls: AtomicUsize,
    }

    impl FakeJudge {
        fn new(reply: Reply) -> Self {
            Self {
                reply,
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl GoalJudge for FakeJudge {
        fn analyze(
            &self,
            _model_id: &str,
            _instructions: &str,
            _prompt: &[u16],
        ) -> impl Future<Output = Result<String, FactoryError>> + Send {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let reply = match self.reply {
                Reply::Text(text) => Some(Ok(text.to_owned())),
                Reply::Fail(message) => Some(Err(FactoryError::new(message))),
                Reply::Hang => None,
            };
            async move {
                match reply {
                    Some(result) => result,
                    None => std::future::pending().await,
                }
            }
        }
    }

    fn record(runs_used: u64, max_runs: Field<u64>) -> GoalRecord {
        GoalRecord {
            id: "g1".into(),
            objective: "ship it".into(),
            status: GoalStatus::Active,
            runs_used,
            active_duration_ms: Field::Absent,
            started_at: 7,
            updated_at: 7,
            max_runs,
            judge_model_id: Field::Absent,
            prompt: Field::Absent,
            paused_reason: Field::Absent,
            extra: Default::default(),
        }
    }

    fn agent() -> AgentGoalSettings {
        AgentGoalSettings {
            judge_model_id: Some("judge-model".to_owned()),
            ..Default::default()
        }
    }

    fn facts<'a>(tool_names: &'a [&'a str]) -> StepFacts<'a> {
        StepFacts {
            step_errored: false,
            goal_configured: true,
            background_pending: false,
            continued: false,
            tool_names,
            output: "still working",
            latest_user: Some(("ship it", 1)),
        }
    }

    fn judged(step: GoalStep) -> Result<JudgeOutcome, Box<dyn Error>> {
        match step {
            GoalStep::Judged(outcome) => Ok(outcome),
            other => Err(format!("expected Judged, got {other:?}").into()),
        }
    }

    #[tokio::test]
    async fn errored_step_is_skipped_without_judging() -> TestResult {
        let judge = FakeJudge::new(Reply::Text(r#"{"decision":"done","reason":"x"}"#));
        let mut f = facts(&[]);
        f.step_errored = true;
        let step = goal_step(
            &record(0, Field::Absent),
            &agent(),
            &f,
            &judge,
            9,
            JUDGE_DEADLINE,
        )
        .await;
        assert_eq!(step, GoalStep::Skip);
        assert_eq!(judge.calls(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn working_memory_only_turn_is_skipped_without_judging() -> TestResult {
        let judge = FakeJudge::new(Reply::Text(r#"{"decision":"done","reason":"x"}"#));
        let tools: &[&str] = &["updateWorkingMemory", "setWorkingMemory"];
        let step = goal_step(
            &record(0, Field::Absent),
            &agent(),
            &facts(tools),
            &judge,
            9,
            JUDGE_DEADLINE,
        )
        .await;
        assert_eq!(step, GoalStep::Skip);
        assert_eq!(judge.calls(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn missing_judge_model_is_skipped_without_judging() -> TestResult {
        let judge = FakeJudge::new(Reply::Text(r#"{"decision":"done","reason":"x"}"#));
        let no_model = AgentGoalSettings::default();
        let step = goal_step(
            &record(0, Field::Absent),
            &no_model,
            &facts(&[]),
            &judge,
            9,
            JUDGE_DEADLINE,
        )
        .await;
        assert_eq!(step, GoalStep::Skip);
        assert_eq!(judge.calls(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn spent_budget_parks_without_judging() -> TestResult {
        let judge = FakeJudge::new(Reply::Text(r#"{"decision":"done","reason":"x"}"#));
        let step = goal_step(
            &record(3, Field::Value(3)),
            &agent(),
            &facts(&[]),
            &judge,
            99,
            JUDGE_DEADLINE,
        )
        .await;
        let GoalStep::Budget(verdict) = step else {
            return Err(format!("expected Budget, got {step:?}").into());
        };
        assert_eq!(verdict.record.status, GoalStatus::Paused);
        assert_eq!(verdict.record.updated_at, 99);
        assert_eq!(judge.calls(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn done_decision_completes_the_goal() -> TestResult {
        let judge = FakeJudge::new(Reply::Text(r#"{"decision":"done","reason":"all good"}"#));
        let outcome = judged(
            goal_step(
                &record(0, Field::Absent),
                &agent(),
                &facts(&[]),
                &judge,
                9,
                JUDGE_DEADLINE,
            )
            .await,
        )?;
        assert!(outcome.complete);
        assert_eq!(outcome.completion_reason.as_deref(), Some("all good"));
        assert_eq!(outcome.scorers.len(), 1);
        assert_eq!(outcome.scorers[0].score, 1.0);
        assert!(!outcome.timed_out);
        assert_eq!(judge.calls(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn continue_decision_leaves_the_goal_open() -> TestResult {
        let judge = FakeJudge::new(Reply::Text(
            r#"{"decision":"continue","reason":"more work"}"#,
        ));
        let outcome = judged(
            goal_step(
                &record(0, Field::Absent),
                &agent(),
                &facts(&[]),
                &judge,
                9,
                JUDGE_DEADLINE,
            )
            .await,
        )?;
        assert!(!outcome.complete);
        assert_eq!(outcome.scorers[0].score, 0.0);
        assert!(!outcome.scorers[0].passed);
        Ok(())
    }

    #[tokio::test]
    async fn unparseable_judge_reply_scores_zero_as_a_threw_scorer() -> TestResult {
        let judge = FakeJudge::new(Reply::Text("not json"));
        let outcome = judged(
            goal_step(
                &record(0, Field::Absent),
                &agent(),
                &facts(&[]),
                &judge,
                9,
                JUDGE_DEADLINE,
            )
            .await,
        )?;
        assert!(!outcome.complete);
        assert!(!outcome.scorers[0].errored);
        assert!(
            outcome
                .completion_reason
                .as_deref()
                .is_some_and(|r| r.starts_with(SCORER_THREW))
        );
        Ok(())
    }

    #[tokio::test]
    async fn judge_call_failure_scores_zero_with_its_message() -> TestResult {
        let judge = FakeJudge::new(Reply::Fail("boom"));
        let outcome = judged(
            goal_step(
                &record(0, Field::Absent),
                &agent(),
                &facts(&[]),
                &judge,
                9,
                JUDGE_DEADLINE,
            )
            .await,
        )?;
        assert!(!outcome.complete);
        assert!(!outcome.timed_out);
        assert_eq!(
            outcome.completion_reason.as_deref(),
            Some("Scorer threw an error: boom")
        );
        Ok(())
    }

    #[tokio::test]
    async fn judge_call_failure_pauses_the_goal_without_spending_a_run() -> TestResult {
        let judge = FakeJudge::new(Reply::Fail("gateway 502"));
        let record = record(1, Field::Absent);
        let outcome =
            judged(goal_step(&record, &agent(), &facts(&[]), &judge, 9, JUDGE_DEADLINE).await)?;
        assert!(outcome.scorers[0].errored);
        let verdict = scarlett_core::contracts::goal_verdict::judged_verdict(
            &record,
            &record,
            &agent(),
            &outcome,
            9,
        )
        .ok_or("not superseded")?;
        assert_eq!(verdict.record.status, GoalStatus::Paused);
        assert_eq!(verdict.record.runs_used, 1);
        assert_eq!(verdict.payload.judge_failed, Some(true));
        assert_eq!(verdict.payload.should_continue, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn judge_past_deadline_is_timed_out_and_errored() -> TestResult {
        let judge = FakeJudge::new(Reply::Hang);
        let outcome = judged(
            goal_step(
                &record(0, Field::Absent),
                &agent(),
                &facts(&[]),
                &judge,
                9,
                Duration::from_millis(10),
            )
            .await,
        )?;
        assert!(!outcome.complete);
        assert!(outcome.timed_out);
        assert!(outcome.scorers[0].errored);
        assert_eq!(outcome.completion_reason.as_deref(), Some(SCORER_TIMED_OUT));
        Ok(())
    }
}
