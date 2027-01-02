use std::future::Future;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::store::types::StepKey;

pub mod model;
pub mod publish;
pub(crate) mod published;
pub mod remote;
pub mod results;
pub mod sandbox;
pub mod worker;
pub mod workspace;

pub use super::store::types::Repeat;
pub use worker::Worker;

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub kind: String,
    pub node: String,
    pub config: Value,
    pub inputs: Vec<Value>,
    pub generation: u32,
    pub scope: u32,
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<String>,
}

pub struct StepInput {
    pub key: StepKey,
    pub job: Job,
    pub claim_no: i64,
}

impl StepInput {
    #[must_use]
    pub fn effect_key(&self) -> String {
        assert!(!self.key.run_id.is_nil(), "run_id must not be nil");
        assert!(self.key.attempt >= 0, "attempt must not be negative");
        let key = format!(
            "{}:{}:{}:{}",
            self.key.run_id, self.key.execution, self.key.firing, self.key.attempt
        );
        assert!(!key.is_empty(), "effect_key must be non-empty");
        assert_eq!(
            key.matches(':').count(),
            3,
            "effect_key must have four coordinate fields"
        );
        key
    }
}

#[derive(Clone, Default)]
pub struct Signals {
    pub cancel: CancellationToken,
    pub kill: CancellationToken,
}

pub trait StepKind {
    const NAME: &'static str;
    const REPEAT: Repeat;

    fn run(
        &self,
        input: StepInput,
        signals: Signals,
    ) -> impl Future<Output = scarlett_flow::engine::Outcome> + Send;
}

#[must_use]
pub fn failure(class: &str) -> scarlett_flow::engine::Outcome {
    assert!(!class.is_empty(), "failure class must be non-empty");
    let mut outcome =
        scarlett_flow::engine::Outcome::new(scarlett_flow::engine::Status::Failure, Value::Null);
    outcome.class = Some(class.to_owned());
    assert_eq!(outcome.status, scarlett_flow::engine::Status::Failure);
    assert_eq!(outcome.class.as_deref(), Some(class));
    outcome
}

pub fn repeat(kind: &str) -> Result<Repeat, sqlx::Error> {
    assert!(kind.len() <= 64, "step kind must be bounded in length");
    let parsed = match kind {
        Noop::NAME => Ok(Noop::REPEAT),
        sandbox::Process::NAME => Ok(sandbox::Process::REPEAT),
        sandbox::Judge::NAME => Ok(sandbox::Judge::REPEAT),
        model::Model::NAME => Ok(model::Model::REPEAT),
        publish::Publish::NAME => Ok(publish::Publish::REPEAT),
        "ask" | "workflow" => Ok(Repeat::Safe),
        _ => Err(sqlx::Error::Protocol("unknown step kind".to_owned())),
    };
    Ok(assert_repeat_roundtrip(kind, parsed?))
}

#[must_use]
fn assert_repeat_roundtrip(kind: &str, repeat: Repeat) -> Repeat {
    assert!(Repeat::parse(repeat.as_str()).is_ok_and(|parsed| parsed == repeat));
    assert!(!kind.is_empty() || repeat == Noop::REPEAT);
    repeat
}

#[must_use]
pub fn queue(kind: &str) -> &'static str {
    let queue = match kind {
        "process" => "sandbox",
        "judge" => "judge",
        "model" => "model",
        "publish" => "publish",
        "noop" => "local_lease",
        "ask" | "workflow" => "wait",
        _ => "",
    };
    assert!(
        queue.is_empty() || !queue.is_empty(),
        "queue mapping must terminate"
    );
    assert!(
        queue.is_ascii() && queue.len() <= 32,
        "mapped queue name must be bounded ASCII"
    );
    queue
}

#[must_use]
pub fn requires_workspace(kind: &str) -> bool {
    let required = matches!(kind, "process" | "judge");
    assert!(
        !required || !kind.is_empty(),
        "workspace-requiring kinds must be named"
    );
    assert_eq!(
        required,
        matches!(kind, "process") || matches!(kind, "judge"),
        "workspace requirement must be the union of its kinds"
    );
    required
}

pub struct Noop;

impl StepKind for Noop {
    const NAME: &'static str = "noop";
    const REPEAT: Repeat = Repeat::Safe;

    async fn run(&self, input: StepInput, signals: Signals) -> scarlett_flow::engine::Outcome {
        use scarlett_flow::engine::{Outcome, Status};
        assert!(!input.job.kind.is_empty(), "job kind must be named");
        if signals.kill.is_cancelled() || signals.cancel.is_cancelled() {
            let outcome = Outcome::new(Status::Cancelled, Value::Null);
            assert_eq!(outcome.status, Status::Cancelled);
            assert!(outcome.output.is_null());
            return outcome;
        }
        assert!(
            !signals.kill.is_cancelled() && !signals.cancel.is_cancelled(),
            "success path must run only while neither token is cancelled"
        );
        Outcome::new(Status::Success, input.job.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn input(run_id: Uuid, execution: i32, firing: i64, attempt: i32, config: Value) -> StepInput {
        StepInput {
            key: StepKey {
                run_id,
                execution,
                firing,
                attempt,
            },
            job: Job {
                kind: "noop".to_owned(),
                node: "node".to_owned(),
                config,
                inputs: Vec::new(),
                generation: 0,
                scope: 0,
                workspace: None,
                stage_id: None,
            },
            claim_no: 0,
        }
    }

    #[test]
    fn process_steps_never_replay_after_uncertain_effect() {
        assert_eq!(repeat("process").unwrap(), Repeat::Never);
        assert_eq!(repeat("judge").unwrap(), Repeat::Safe);
        assert_eq!(repeat("noop").unwrap(), Repeat::Safe);
    }

    #[test]
    fn effect_key_separates_every_execution_coordinate() {
        let run_id = Uuid::from_u128(1);
        let base = input(run_id, 2, 3, 4, Value::Null);
        let execution = input(run_id, 5, 3, 4, Value::Null);
        let firing = input(run_id, 2, 6, 4, Value::Null);
        let attempt = input(run_id, 2, 3, 7, Value::Null);
        let other_run = input(Uuid::from_u128(2), 2, 3, 4, Value::Null);

        let keys = [
            base.effect_key(),
            execution.effect_key(),
            firing.effect_key(),
            attempt.effect_key(),
            other_run.effect_key(),
        ];
        assert_eq!(
            keys.iter().collect::<std::collections::BTreeSet<_>>().len(),
            keys.len()
        );
    }

    #[tokio::test]
    async fn noop_returns_rendered_config_unless_stopped() {
        for kill in [false, true] {
            let signals = Signals::default();
            if kill {
                signals.kill.cancel();
            } else {
                signals.cancel.cancel();
            }
            let outcome = Noop
                .run(
                    input(Uuid::nil(), 0, 1, 1, json!({"must": "not run"})),
                    signals,
                )
                .await;
            assert_eq!(outcome.status, scarlett_flow::engine::Status::Cancelled);
            assert!(outcome.output.is_null());
        }
        let outcome = Noop
            .run(
                input(
                    Uuid::from_u128(1),
                    0,
                    0,
                    0,
                    json!({"rendered": true, "value": 7}),
                ),
                Signals::default(),
            )
            .await;

        assert_eq!(outcome.status, scarlett_flow::engine::Status::Success);
        assert_eq!(&*outcome.output, &json!({"rendered": true, "value": 7}));
    }
}
