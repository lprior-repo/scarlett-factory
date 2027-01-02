use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::time::sleep;

use super::super::super::{
    factory_request_auth::RequestAuth, factory_scarlett_api_workflows,
    factory_stored_judge_runtime::{self, StoredJudgeConfig},
    parity::mastra::stored_scope::StoredScope,
};
use super::super::targeted_scoring::ScoringRuntime;
use super::{AgentRun, output_processor, output_processor::ProcessorError};
use super::*;

const MAX_RETRIES: i64 = 10;
const MAX_BACKOFF_SECS: u64 = 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TargetKind {
    Agent,
    #[default]
    OutputProcessor,
    Workflow,
    Scorer,
}

impl TargetKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::OutputProcessor | Self::Workflow => "workflow",
            Self::Scorer => "scorer",
        }
    }

    fn parse(kind: Option<&str>, has_agent: bool) -> Option<Self> {
        match kind {
            Some("agent") => Some(Self::Agent),
            Some("workflow") => Some(Self::Workflow),
            Some("scorer") => Some(Self::Scorer),
            Some(_) => None,
            None if has_agent => Some(Self::Agent),
            None => Some(Self::OutputProcessor),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TargetRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<AgentRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_retries: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_concurrency: Option<u64>,
}

impl TargetRun {
    pub(super) fn output_processor() -> Self {
        Self::new(None, None, Some(output_processor::TARGET_ID.to_owned()))
    }

    pub(super) fn agent(agent: AgentRun) -> Self {
        Self::new(None, Some(agent), None)
    }

    pub(super) fn workflow(id: &str) -> Self {
        Self::new(Some("workflow".to_owned()), None, Some(id.to_owned()))
    }

    pub(super) fn scorer(id: &str) -> Self {
        Self::new(Some("scorer".to_owned()), None, Some(id.to_owned()))
    }

    fn new(kind: Option<String>, agent: Option<AgentRun>, target_id: Option<String>) -> Self {
        Self {
            kind,
            agent,
            target_id,
            max_retries: None,
            max_concurrency: None,
        }
    }

    pub(super) fn kind(&self) -> TargetKind {
        TargetKind::parse(self.kind.as_deref(), self.agent.is_some())
            .unwrap_or(TargetKind::OutputProcessor)
    }

    pub(super) fn target_type(&self) -> &'static str {
        self.kind().as_str()
    }

    pub(super) fn target_id(&self) -> &str {
        self.agent.as_ref().map_or_else(
            || {
                self.target_id
                    .as_deref()
                    .unwrap_or(output_processor::TARGET_ID)
            },
            AgentRun::id,
        )
    }

    pub(super) fn validate(&self, input: &Value) -> Result<(), ProcessorError> {
        match self.kind() {
            TargetKind::Agent => super::agent::validate(input),
            TargetKind::OutputProcessor => output_processor::validate(input),
            TargetKind::Workflow => {
                if factory_scarlett_api_workflows::processor_accepts(self.target_id(), input) {
                    Ok(())
                } else {
                    Err(ProcessorError::Input(WORKFLOW_INPUT_HELP))
                }
            }
            TargetKind::Scorer if input.is_null() => {
                Err(ProcessorError::Input(SCORER_INPUT_HELP))
            }
            TargetKind::Scorer => Ok(()),
        }
    }

    pub(super) async fn execute(
        &self,
        project: &ProjectReads,
        scoring: &ScoringRuntime,
        config: &StoredJudgeConfig,
        scope: &StoredScope,
        auth: &RequestAuth,
        experiment_id: &str,
        dataset_id: &str,
        item_id: &str,
        attempt: i32,
        input: &Value,
        context: &Map<String, Value>,
    ) -> (Result<Value, ProcessorError>, i32) {
        match self.kind() {
            TargetKind::Agent => match &self.agent {
                Some(agent) => agent.execute(project, input).await,
                None => (Err(ProcessorError::Input(AGENT_INPUT_HELP)), 0),
            },
            TargetKind::OutputProcessor => (output_processor::execute(input, context), 0),
            TargetKind::Workflow => {
                let mut retries = 0_i32;
                loop {
                    let outcome =
                        factory_scarlett_api_workflows::run_dataset_target(self.target_id(), input)
                            .await
                            .map_err(ProcessorError::Agent);
                    if outcome.is_ok() || i64::from(retries) >= self.retry_limit() {
                        return (outcome, retries);
                    }
                    retries += 1;
                    backoff(retries).await;
                }
            }
            TargetKind::Scorer => {
                if !scoring.enabled() {
                    return (
                        Err(ProcessorError::Agent(SCORER_UNAVAILABLE.to_owned())),
                        0,
                    );
                }
                let mut retries = 0_i32;
                loop {
                    let outcome = factory_stored_judge_runtime::run_scorer_target(
                        &project.pool,
                        config,
                        scope,
                        auth,
                        experiment_id,
                        dataset_id,
                        item_id,
                        attempt,
                        self.target_id(),
                        input,
                    )
                    .await
                    .map_err(|message| {
                        if message == SCORER_INPUT_HELP {
                            ProcessorError::Input(SCORER_INPUT_HELP)
                        } else {
                            ProcessorError::Agent(message)
                        }
                    });
                    if outcome.is_ok() || i64::from(retries) >= self.retry_limit() {
                        return (outcome, retries);
                    }
                    retries += 1;
                    backoff(retries).await;
                }
            }
        }
    }

    fn retry_limit(&self) -> i64 {
        self.max_retries
            .map_or(0, |retries| i64::try_from(retries).unwrap_or(MAX_RETRIES))
            .min(MAX_RETRIES)
    }
}

const WORKFLOW_INPUT_HELP: &str =
    "A workflow item needs the phase and messages its processor expects";
const AGENT_INPUT_HELP: &str = "The saved agent target is missing";
const SCORER_INPUT_HELP: &str = "A scorer item needs a non-null input and a valid scorer id";
const SCORER_UNAVAILABLE: &str = "Native scorer targets require a configured stored judge";

async fn backoff(retries: i32) {
    let shift = u32::try_from(retries).unwrap_or(u32::MAX).min(5);
    sleep(Duration::from_secs(
        (1_u64 << shift).min(MAX_BACKOFF_SECS),
    ))
    .await;
}

pub(super) fn request_options(
    request: &Value,
    headers: &HeaderMap,
) -> Result<(Option<u64>, Option<u64>), Response> {
    let max_retries = super::agent::whole_number(request, "maxRetries", 0..=MAX_RETRIES, headers)?;
    let max_concurrency =
        super::agent::whole_number(request, "maxConcurrency", 1..=i64::MAX, headers)?
            .map(|value| u64::try_from(value).unwrap_or(u64::MAX));
    Ok((max_retries, max_concurrency))
}

pub(super) fn scorer_target_not_configured(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        serde_json::json!({"error":SCORER_UNAVAILABLE}),
        headers,
    )
}
