use rig_core::completion::Usage;
use serde_json::Value;

use crate::turn::provider::AsyncProvider;
use crate::turn::turn_loop::{
    ParkedCall, RunLifecycle, StepRecord, ToolAuthorizer, TurnFailure, drive_turn,
};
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
    pub parked: Option<ParkedCall>,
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
    P: AsyncProvider + Sync,
    A: ToolAuthorizer + Sync,
    L: RunLifecycle + Sync,
    TurnTools: Sync,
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
        parked: output.parked,
        sources: Vec::new(),
        files: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::FactoryError;
    use crate::turn::provider::{ProviderReply, WireRequest};
    use crate::turn::turn_loop::{Authorization, Unrestricted};
    use crate::turn::turn_registry::Registry;
    use crate::turn::turn_tools::{Tool, ToolFuture, ToolHandler};
    use futures_executor::block_on;
    use serde_json::json;

    struct EchoHandler;

    impl ToolHandler for EchoHandler {
        fn call(&self, input: Value) -> ToolFuture {
            Box::pin(async move { Ok(json!({"echoed": input["text"]})) })
        }
    }

    fn echo_tools() -> TurnTools {
        Registry::new(vec![Tool {
            name: "echo".to_owned(),
            description: "echo".to_owned(),
            input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
            handler: Box::new(EchoHandler),
        }])
        .expect("registry builds")
        .for_turn(None)
        .expect("turn tools build")
    }

    struct ScriptedProvider {
        reply: ProviderReply,
    }

    impl AsyncProvider for ScriptedProvider {
        fn send(
            &self,
            _request: &WireRequest,
        ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send {
            std::future::ready(Ok(self.reply.clone()))
        }
    }

    struct ParkAll;

    impl ToolAuthorizer for ParkAll {
        fn authorize(&self, _name: &str, _input: &Value) -> Authorization {
            Authorization::Park
        }
    }

    fn request<'a>(config: &'a ModelConfig, tools: &'a TurnTools) -> GenerateRequest<'a> {
        GenerateRequest {
            config,
            prompt: "hi",
            tools,
        }
    }

    #[test]
    fn parked_turn_surfaces_the_parked_call_instead_of_a_plain_success() {
        let provider = ScriptedProvider {
            reply: ProviderReply {
                status: 200,
                body: json!({
                    "id": "msg_x",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-test",
                    "content": [
                        {"type": "tool_use", "id": "tu_1", "name": "echo", "input": {"text": "hold"}}
                    ],
                    "stop_reason": "tool_use",
                    "stop_sequence": null,
                    "usage": {"input_tokens": 3, "output_tokens": 2},
                }),
                raw: String::new(),
            },
        };
        let config = ModelConfig {
            model: "claude-test".to_owned(),
            max_tokens: 128,
            instructions: None,
            api_key: Some("test-key".to_owned()),
        };
        let tools = echo_tools();
        let output = block_on(generate(
            &provider,
            &ParkAll,
            &Unrestricted,
            &request(&config, &tools),
        ))
        .expect("parked turn returns Ok");

        assert_eq!(
            output.parked,
            Some(ParkedCall {
                id: "tu_1".to_owned(),
                name: "echo".to_owned(),
                input: json!({"text": "hold"}),
            }),
            "a suspended turn must expose the parked call so callers can resume it"
        );
        assert_eq!(output.finish_reason, "tool-calls");
        assert_eq!(output.steps, 1);
    }

    #[test]
    fn provider_api_failure_reaches_the_caller_with_status_and_retryability() {
        let raw = r#"{"error":{"message":"provider boom"}}"#;
        let provider = ScriptedProvider {
            reply: ProviderReply {
                status: 503,
                body: serde_json::from_str(raw).expect("valid error body"),
                raw: raw.to_owned(),
            },
        };
        let config = ModelConfig {
            model: "claude-test".to_owned(),
            max_tokens: 128,
            instructions: None,
            api_key: Some("test-key".to_owned()),
        };
        let tools = echo_tools();
        let failure = block_on(generate(
            &provider,
            &ParkAll,
            &Unrestricted,
            &request(&config, &tools),
        ))
        .expect_err("provider failure must propagate");

        assert_eq!(
            failure,
            TurnFailure::ApiCall {
                status: 503,
                message: "provider boom".to_owned(),
                response_body: raw.to_owned(),
                is_retryable: true,
            }
        );
    }
}
