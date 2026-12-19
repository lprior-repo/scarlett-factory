use rig_core::completion::Usage;
use serde_json::Value;

use crate::turn::provider::AsyncProvider;
use crate::turn::turn_loop::{RunLifecycle, StepRecord, ToolAuthorizer, TurnFailure, drive_turn};
use crate::turn::turn_registry::TurnTools;
use crate::turn::turn_wire::ModelConfig;

pub struct GenerateRequest<'a> {
    pub config: &'a ModelConfig,
    pub prompt: &'a str,
    pub tools: &'a TurnTools,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GenerateOutput {
    pub text: String,
    pub finish_reason: &'static str,
    pub steps: usize,
    pub usage: Usage,
    pub step_records: Vec<StepRecord>,
    pub sources: Vec<Value>,
    pub files: Vec<Value>,
}

pub async fn generate<P, A, L>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    request: &GenerateRequest<'_>,
) -> Result<GenerateOutput, TurnFailure>
where
    P: AsyncProvider,
    A: ToolAuthorizer,
    L: RunLifecycle,
{
    let output = drive_turn(
        provider,
        authorizer,
        lifecycle,
        request.config,
        request.prompt,
        request.tools,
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
