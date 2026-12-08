//! One generate call: a turn run over the Anthropic wire, with the output
//! shape executeAgent reads. The OpenAI Responses leg is not here yet; its
//! wire lives in `responses_tool_loop` and needs a public constructor.

use rig_core::completion::Usage;
use serde_json::Value;

use crate::goal_step::GoalJudge;
use crate::provider::AsyncProvider;
use crate::turn_loop::{
    GoalContext, RunLifecycle, StepRecord, ToolAuthorizer, TurnCall, TurnFailure, drive_turn,
};
use crate::turn_registry::TurnTools;
use crate::turn_wire::ModelConfig;

/// What one generate call asks for. `goal` is the thread's goal context when the
/// thread has a goal; `None` runs the turn with no goal step.
pub struct GenerateRequest<'a, J> {
    pub config: &'a ModelConfig,
    pub prompt: &'a str,
    pub tools: &'a TurnTools,
    pub goal: Option<GoalContext<'a, J>>,
}

/// A finished generate call. `sources` and `files` are always present; the
/// Anthropic wire does not record either yet, so they are empty.
#[derive(Clone, Debug, PartialEq)]
pub struct GenerateOutput {
    pub text: String,
    pub finish_reason: &'static str,
    pub steps: usize,
    /// The turn's usage summed over its steps.
    pub usage: Usage,
    /// Usage and tool activity of each model step, in order.
    pub step_records: Vec<StepRecord>,
    pub sources: Vec<Value>,
    pub files: Vec<Value>,
}

/// Runs one generate call over the Anthropic wire.
pub async fn generate<P, A, L, J>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    request: GenerateRequest<'_, J>,
) -> Result<GenerateOutput, TurnFailure>
where
    P: AsyncProvider,
    A: ToolAuthorizer,
    L: RunLifecycle,
    J: GoalJudge + Sync,
{
    let output = drive_turn(
        provider,
        authorizer,
        lifecycle,
        request.config,
        TurnCall {
            prompt: request.prompt,
            tools: request.tools,
            goal: request.goal,
        },
    )
    .await?;
    let usage = output.usage();
    Ok(GenerateOutput {
        text: output.text,
        finish_reason: output.finish_reason,
        steps: output.steps,
        usage,
        step_records: output.step_records,
        sources: Vec::new(),
        files: Vec::new(),
    })
}
