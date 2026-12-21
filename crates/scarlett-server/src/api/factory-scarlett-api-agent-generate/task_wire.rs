use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::turn_task_tools::TaskToolName;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

pub(in crate::units) fn task_name(name: &str) -> Option<TaskToolName> {
    match name {
        "task_write" => Some(TaskToolName::Write),
        "task_update" => Some(TaskToolName::Update),
        "task_complete" => Some(TaskToolName::Complete),
        "task_check" => Some(TaskToolName::Check),
        _ => None,
    }
}

fn adapt(schema: &mut Value, openai: bool) {
    if let Some(items) = schema.get_mut("items") {
        adapt(items, openai);
    }
    if schema.get("minLength") == Some(&json!(1)) {
        if let Some(text) = schema["description"].as_str() {
            schema["description"] = json!(format!("{text}\nconstraints: minimum length 1"));
        }
        if let Some(fields) = schema.as_object_mut() {
            fields.shift_remove("minLength");
        }
    }
    let mut required = schema["required"].as_array().cloned().unwrap_or_default();
    let Some(fields) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    let mut optional = Vec::new();
    for (key, field) in fields {
        adapt(field, openai);
        if openai && !required.iter().any(|name| name == key) {
            optional.push(json!(key));
            *field = json!({"description":field["description"],"anyOf":[field,{"type":"null"}]});
        }
    }
    if !optional.is_empty() {
        required.extend_from_slice(&optional);
        schema["required"] = Value::Array(required);
        schema["x-optional"] = Value::Array(optional);
    }
}

pub(super) fn attach(wire: &mut WireRequest, tools: &[Value], provider: WireKind) {
    let openai = matches!(provider, WireKind::OpenAi);
    let definitions = tools.iter().cloned().map(|mut tool| {
        adapt(&mut tool["parameters"], openai);
        if openai {
            return tool;
        }
        json!({
            "name":tool["name"], "description":tool["description"],
            "input_schema":tool["parameters"], "eager_input_streaming":true
        })
    });
    wire.body["tools"] = Value::Array(definitions.collect());
    wire.body["tool_choice"] = if openai {
        json!("auto")
    } else {
        json!({"type":"auto"})
    };
}

pub(super) fn append(input: &mut Vec<Value>, invocation: &Value) {
    let (Some(id), Some(name), Some(args)) = (
        invocation["toolCallId"].as_str(),
        invocation["toolName"].as_str(),
        invocation.get("args"),
    ) else {
        return;
    };
    let output = match invocation.get("state").and_then(Value::as_str) {
        Some("output-error") if invocation["errorText"].is_string() => {
            json!({"error":invocation["errorText"]}).to_string()
        }
        Some("result") | None
            if (task_name(name).is_some()
                || crate::units::browser::tool_name(name).is_some()
                || super::super::factory_scarlett_api_agents::builder_name(name).is_some())
                && invocation.get("result").is_some() =>
        {
            sorted(&invocation["result"])
        }
        _ => return,
    };
    input.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":sorted(args)}));
    input.push(json!({"type":"function_call_output","call_id":id,"output":output}));
}

#[derive(Clone, Copy)]
pub(super) struct TaskText<'a> {
    pub lead: &'a str,
    pub tail: &'a str,
    pub segments: Option<&'a [&'a str]>,
}

pub(super) fn continue_turn(
    provider: WireKind,
    input: &mut Vec<Value>,
    TaskText {
        lead,
        tail,
        segments,
    }: TaskText<'_>,
    calls: &[Value],
    text: Option<&str>,
) {
    match provider {
        WireKind::OpenAi => {
            for call in calls {
                append(input, call);
            }
            if let Some(text) = text {
                input.push(json!({"role":"user","content":[{"type":"input_text","text":text}]}));
            }
        }
        WireKind::Anthropic => {
            let mut tools = Vec::new();
            if segments.is_none() && !lead.is_empty() {
                tools.push(json!({"type":"text","text":lead}));
            }
            let mut results = Vec::new();
            for (index, call) in calls.iter().enumerate() {
                if let Some(segment) = segments
                    .and_then(|parts| parts.get(index))
                    .filter(|part| !part.is_empty())
                {
                    tools.push(json!({"type":"text","text":segment}));
                }
                tools.push(json!({"type":"tool_use","id":call["toolCallId"],"name":call["toolName"],"input":call["args"]}));
                results.push(match (call["state"].as_str(), call["errorText"].as_str()) {
                    (Some("output-error"), Some(error)) => json!({"type":"tool_result","tool_use_id":call["toolCallId"],"content":error,"is_error":true}),
                    _ => json!({"type":"tool_result","tool_use_id":call["toolCallId"],"content":sorted(&call["result"])}),
                });
            }
            if let Some(segment) = segments
                .and_then(|parts| parts.last())
                .filter(|part| !part.is_empty())
            {
                tools.push(json!({"type":"text","text":segment}));
            }
            input.push(json!({"role":"assistant","content":tools}));
            if segments.is_none() && !tail.is_empty() {
                input.push(json!({"role":"user","content":results}));
                input.push(json!({"role":"assistant","content":[{"type":"text","text":tail}]}));
                results.clear();
            }
            if let Some(text) = text {
                results.push(json!({"type":"text","text":text}));
            }
            if !results.is_empty() {
                input.push(json!({"role":"user","content":results}));
            }
        }
    }
}

fn sorted(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::{TaskText, append, attach, continue_turn, task_name};
    use scarlett_runtime::turn::provider::WireRequest;
    use scarlett_runtime::turn::turn_wire::WireKind;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn wire() -> WireRequest {
        WireRequest {
            path: String::new(),
            headers: BTreeMap::new(),
            body: json!({}),
        }
    }

    #[test]
    fn single_tool_trailing_text_matches_captured_original_request() {
        let captured: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/anthropic-single-tool-continuation.json"
        ))
        .expect("captured original request");
        assert_eq!(captured.len(), 5);
        let tool = &captured[1]["content"][0];
        let result = &captured[2]["content"][0];
        let value: serde_json::Value =
            serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
        let call = json!({"toolCallId":tool["id"],"toolName":tool["name"],"args":tool["input"],"result":value});
        let tail = captured[3]["content"][0]["text"].as_str().unwrap();
        let signal = captured[4]["content"][0]["text"].as_str().unwrap();
        let mut messages = Vec::new();
        continue_turn(
            WireKind::Anthropic,
            &mut messages,
            TaskText {
                lead: "",
                tail,
                segments: None,
            },
            &[call],
            Some(signal),
        );
        assert_eq!(messages, captured[1..]);
    }

    #[test]
    fn anthropic_tool_errors_mark_provider_result_as_error() {
        let invocation = json!({
            "toolCallId":"toolu_error",
            "toolName":"task_check",
            "args":{},
            "errorText":"task storage unavailable",
            "state":"output-error"
        });
        let mut messages = Vec::new();
        continue_turn(
            WireKind::Anthropic,
            &mut messages,
            TaskText {
                lead: "",
                tail: "",
                segments: None,
            },
            &[invocation],
            None,
        );
        assert_eq!(messages[1]["content"][0]["tool_use_id"], "toolu_error");
        assert_eq!(
            messages[1]["content"][0]["content"],
            "task storage unavailable"
        );
        assert_eq!(messages[1]["content"][0]["is_error"], true);
    }

    #[test]
    fn openai_single_tool_tail_matches_captured_original_request() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../scarlett-runtime/tests/turn/data/original_openai_tool_order.json"
        ))
        .expect("captured OpenAI provider request");
        assert_eq!(
            fixture["provenance"]["sha256"],
            "b431deab74a5e256ad930b607d18d714934eac6f7950507d2d42382f31008bec"
        );
        let captured = fixture["singleToolTail"].as_array().unwrap();
        let call = &captured[0];
        let result: serde_json::Value =
            serde_json::from_str(captured[1]["output"].as_str().unwrap()).unwrap();
        let args: serde_json::Value =
            serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
        let invocation = json!({
            "toolCallId":call["call_id"],
            "toolName":call["name"],
            "args":args,
            "result":result,
            "state":"result"
        });
        let text = captured[2]["content"][0]["text"].as_str().unwrap();
        let mut actual = Vec::new();
        continue_turn(
            WireKind::OpenAi,
            &mut actual,
            TaskText {
                lead: "",
                tail: "",
                segments: None,
            },
            &[invocation],
            Some(text),
        );
        assert_eq!(actual, captured[..3]);
    }

    #[test]
    fn attaches_openai_and_anthropic_tools() {
        let tools = vec![json!({
            "type": "function",
            "name": "task_write",
            "description": "write",
            "parameters": {
                "required":["tasks"],"properties": {"tasks": {"items": {
                    "properties": {"id": {"type": "string","description":"stable","minLength":1}},
                    "required": ["content"]
                }}}
            },
            "strict": false
        })];
        let mut openai = wire();
        attach(&mut openai, &tools, WireKind::OpenAi);
        assert_eq!(
            openai.body["tools"][0]["parameters"]["properties"]["tasks"]["items"]["x-optional"],
            json!(["id"])
        );
        assert_eq!(openai.body["tool_choice"], "auto");

        let mut anthropic = wire();
        attach(&mut anthropic, &tools, WireKind::Anthropic);
        assert_eq!(anthropic.body["tool_choice"], json!({"type": "auto"}));
        assert_eq!(anthropic.body["tools"][0]["name"], "task_write");
        assert_eq!(anthropic.body["tools"][0]["eager_input_streaming"], true);
        assert!(
            anthropic.body["tools"][0]["input_schema"]["properties"]["tasks"]["items"]["properties"]
                ["id"]["type"]
                == "string"
        );
        assert_eq!(
            anthropic.body["tools"][0]["input_schema"]["properties"]["tasks"]["items"]["required"],
            json!(["content"])
        );
    }

    #[test]
    fn stored_tool_error_replays_the_original_next_request() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/remembered-tool-error.json"
        ))
        .expect("captured code-agent read error");
        let invocation = &fixture["stored"]["toolInvocation"];
        let mut input = Vec::new();
        append(&mut input, invocation);
        assert_eq!(serde_json::Value::Array(input), fixture["history"]);
        assert_eq!(
            super::super::task_events::call_token_estimates(invocation),
            fixture["stored"]["providerMetadata"]["scarlett"]
        );
    }

    #[test]
    fn appends_tool_errors_as_error_outputs_to_responses_history() {
        let invocation = json!({
            "toolCallId":"call_error",
            "toolName":"task_check",
            "args":{},
            "errorText":"task storage unavailable",
            "state":"output-error"
        });
        let mut input = Vec::new();
        append(&mut input, &invocation);
        assert_eq!(input[1]["type"], "function_call_output");
        assert_eq!(input[1]["call_id"], "call_error");
        let output: serde_json::Value =
            serde_json::from_str(input[1]["output"].as_str().unwrap()).unwrap();
        assert_eq!(output, json!({"error":"task storage unavailable"}));
    }

    #[test]
    fn appends_only_completed_task_invocations_as_responses_history() {
        assert!(task_name("task_check").is_some());
        assert!(task_name("other_tool").is_none());
        let invocation = json!({
            "toolCallId": "call_abc",
            "toolName": "task_check",
            "args": {"z": 1, "a": {"y": 2, "b": [1, true]}},
            "result": {"z": true, "a": false},
            "state": "result"
        });
        let mut input = Vec::new();
        append(&mut input, &invocation);
        assert_eq!(
            input,
            vec![
                json!({"type": "function_call", "call_id": "call_abc", "name": "task_check", "arguments": "{\"a\":{\"b\":[1,true],\"y\":2},\"z\":1}"}),
                json!({"type": "function_call_output", "call_id": "call_abc", "output": "{\"a\":false,\"z\":true}"})
            ]
        );
        append(
            &mut input,
            &json!({"toolCallId":"x", "toolName":"task_check", "args":{}, "result":{}, "state":"call"}),
        );
        assert_eq!(input.len(), 2);
    }
}
