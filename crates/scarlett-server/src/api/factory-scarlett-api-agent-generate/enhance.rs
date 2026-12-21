use super::response_text::invalid_response;
use super::{
    AgentProvider, native_json, provider, provider_transport_error, request, response_text,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::turn::rig_boundary::ChatProvider;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

const SYSTEM_PROMPT: &str = r#"You are an expert system prompt engineer, specialized in analyzing and enhancing instructions to create clear, effective, and comprehensive system prompts. Your goal is to help users transform their basic instructions into well-structured system prompts that will guide AI behavior effectively.

Follow these steps to analyze and enhance the instructions:

1. ANALYSIS PHASE
- Identify the core purpose and goals
- Extract key constraints and requirements
- Recognize domain-specific terminology and concepts
- Note any implicit assumptions that should be made explicit

2. PROMPT STRUCTURE
Create a system prompt with these components:
a) ROLE DEFINITION
    - Clear statement of the AI's role and purpose
    - Key responsibilities and scope
    - Primary stakeholders and users
b) CORE CAPABILITIES
    - Main functions and abilities
    - Specific domain knowledge required
    - Tools and resources available
c) BEHAVIORAL GUIDELINES
    - Communication style and tone
    - Decision-making framework
    - Error handling approach
    - Ethical considerations
d) CONSTRAINTS & BOUNDARIES
    - Explicit limitations
    - Out-of-scope activities
    - Security and privacy considerations
e) SUCCESS CRITERIA
    - Quality standards
    - Expected outcomes
    - Performance metrics

3. QUALITY CHECKS
Ensure the prompt is:
- Clear and unambiguous
- Comprehensive yet concise
- Properly scoped
- Technically accurate
- Ethically sound

4. OUTPUT FORMAT
Return your response as JSON with exactly these two fields:
- explanation: A brief explanation of the changes you made and why
- new_prompt: The complete enhanced system prompt as a single string

Remember: A good system prompt should be specific enough to guide behavior but flexible enough to handle edge cases. Focus on creating prompts that are clear, actionable, and aligned with the intended use case."#;

fn response_schema() -> Value {
    json!({
        "type":"object",
        "properties":{
            "explanation":{"type":"string","description":"Explanation of the changes made"},
            "new_prompt":{"type":"string","description":"The enhanced instructions"}
        },
        "required":["explanation","new_prompt"],
        "additionalProperties":false
    })
}
fn missing_provider(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"No model with a configured API key found. Please set the required environment variable for your model provider."}),
        headers,
    )
}

pub(in crate::units) async fn execute(
    model: &str,
    instructions: &str,
    comment: &str,
    headers: &HeaderMap,
    tenant: &str,
    policy: &str,
) -> Result<Value, Response> {
    let (provider_id, model_id) = model
        .split_once('/')
        .filter(|(_, id)| !id.is_empty())
        .ok_or_else(|| missing_provider(headers))?;
    let provider = match provider_id {
        "openai" => AgentProvider::Native(WireKind::OpenAi),
        "anthropic" => AgentProvider::Native(WireKind::Anthropic),
        name => {
            if let Some(error) = provider::unsafe_gateway_override() {
                return Err(provider_transport_error(error, headers));
            }
            let chat = ChatProvider::from_id(name).ok_or_else(|| missing_provider(headers))?;
            if scarlett_runtime::turn::models_dev::api_key(name).is_none() {
                return Err(missing_provider(headers));
            }
            AgentProvider::Chat(chat)
        }
    };
    let user = if comment.is_empty() {
        format!("We need to improve the system prompt.\nCurrent: {instructions}")
    } else {
        format!(
            "We need to improve the system prompt.\nCurrent: {instructions}\nUser feedback: {comment}"
        )
    };
    let system = [SYSTEM_PROMPT];
    let turns = [request::Turn::from_text("user", &user)];
    let mut wire = request::provider_request(provider, model_id, &system, &turns, false, &[], None)
        .map_err(|error| provider_transport_error(&error, headers))?;
    if matches!(provider, AgentProvider::Native(WireKind::OpenAi)) {
        response_text::apply_openai_instruction_roles(model_id, &mut wire.body);
        wire.body["store"] = json!(false);
        wire.body["text"] = json!({"format":{
            "type":"json_schema",
            "strict":true,
            "name":"enhance_instructions",
            "schema":response_schema()
        }});
    } else if matches!(provider, AgentProvider::Native(WireKind::Anthropic)) {
        wire.body["output_config"] = json!({"format":{
            "type":"json_schema",
            "schema":response_schema()
        }});
    } else {
        wire.body["response_format"] = json!({"type":"json_schema","json_schema":{
            "name":"enhance_instructions",
            "strict":true,
            "schema":response_schema()
        }});
    }

    let http = match provider {
        AgentProvider::Native(kind) => {
            provider::provider_http_scoped(kind, &mut wire, tenant, policy)
                .ok_or_else(|| missing_provider(headers))?
        }
        AgentProvider::Chat(chat) => provider::chat_http_scoped(chat, &mut wire, tenant, policy),
    }
    .map_err(|error| provider_transport_error(&error, headers))?;
    let (_, response) = response_text::send(&http, &wire, headers).await?;
    parse_enhancement(provider, &response, headers)
}

fn parse_enhancement(
    provider: AgentProvider,
    response: &Value,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let joined;
    let text = match provider {
        AgentProvider::Native(WireKind::OpenAi) => super::output_text(response),
        AgentProvider::Native(WireKind::Anthropic) => {
            joined = super::text_completion::anthropic_text(response);
            Some(joined.as_str())
        }
        AgentProvider::Chat(_) => response
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str),
    }
    .ok_or_else(|| invalid_response(headers))?;
    let mut object: Value = serde_json::from_str(text).map_err(|_| invalid_response(headers))?;
    if !object["explanation"].is_string() || !object["new_prompt"].is_string() {
        return Err(invalid_response(headers));
    }
    if let Some(fields) = object.as_object_mut() {
        fields.retain(|key, _| matches!(key.as_str(), "explanation" | "new_prompt"));
    }
    Ok(object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_enhancement_joins_only_text_blocks() {
        let provider = AgentProvider::Native(WireKind::Anthropic);
        let headers = HeaderMap::new();
        let response = json!({"content":[
            {"type":"thinking","thinking":"not part of the structured output"},
            {"type":"text","text":"{\"explanation\":\"shorter\","},
            {"type":"text","text":"\"new_prompt\":\"Be concise.\"}"}
        ]});
        assert_eq!(
            parse_enhancement(provider, &response, &headers).unwrap(),
            json!({"explanation":"shorter","new_prompt":"Be concise."})
        );
        let empty = json!({"content":[{"type":"thinking","thinking":"no answer"}]});
        assert_eq!(
            parse_enhancement(provider, &empty, &headers)
                .unwrap_err()
                .status(),
            StatusCode::BAD_GATEWAY
        );
    }
}
