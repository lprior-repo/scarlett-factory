use super::task_wire::TaskText;
use super::{memory, openai::stream_payload, stream::StreamContext, usage};
use factory_turn::turn_wire::WireKind;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Steps {
    steps: Vec<Value>,
    timeline: Vec<Value>,
}

impl Steps {
    pub(super) fn record(
        &mut self,
        provider: WireKind,
        ctx: &StreamContext,
        response: &Value,
        TaskText { lead, tail }: TaskText<'_>,
        calls: &[Value],
        injected: Option<&str>,
    ) -> Value {
        let mut payload = match provider {
            WireKind::OpenAi => stream_payload(ctx, response),
            WireKind::Anthropic => super::anthropic::anthropic_stream_payload(ctx, response, lead),
        };
        let mut step = payload["output"]["steps"][0].take();
        let text_part = |text: &str| json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":ctx.timestamp}}});
        let mut finalized = Vec::new();
        if !lead.is_empty() {
            finalized.push(text_part(lead));
        }
        let last = (!tail.is_empty()).then(|| {
            payload["output"]["text"] = format!("{lead}{tail}").into();
            text_part(tail)
        });
        let [mut assistant, mut tool] = pair(calls, finalized.clone());
        let mut content = assistant["content"].as_array().cloned().unwrap_or_default();
        for part in &mut content {
            part["providerOptions"]["mastra"] = json!({"createdAt":ctx.timestamp});
        }
        let mut response_messages = vec![
            json!({"role":"assistant","content":content}),
            json!({"role":"tool","content":[]}),
        ];
        let mut trailing = last
            .as_ref()
            .map(|part| json!({"role":"assistant","content":[part]}));
        response_messages.extend(trailing.iter().cloned());
        content.extend(last.iter().cloned());
        step["content"] = content.into();
        step["response"]["messages"] = response_messages.into();
        payload["output"]["toolCalls"] = Value::Array(calls.iter().map(output_call).collect());
        payload["stepResult"]["reason"] = json!("tool-calls");
        payload["stepResult"]["isContinued"] = json!(true);
        let mut new = vec![&assistant, &tool];
        new.extend(trailing.iter());
        self.project(ctx, &mut payload, &mut step, &new);

        let offset = finalized.len();
        if !lead.is_empty() {
            assistant["content"][0]["providerOptions"]["mastra"]["tokenEstimate"] =
                memory::token_estimate("text", lead);
        }
        for (i, call) in calls.iter().enumerate() {
            let estimates = call_token_estimates(call);
            assistant["content"][offset + i]["providerOptions"]["mastra"] = estimates.clone();
            tool["content"][i]["providerOptions"]["mastra"] = estimates;
            finalized.push(match provider {
                WireKind::OpenAi => assistant["content"][offset + i].clone(),
                WireKind::Anthropic => call_part(call),
            });
            let mut result = tool["content"][i].clone();
            if let Some(fields) = result.as_object_mut() {
                fields.shift_remove("providerOptions");
            }
            finalized.push(result);
        }
        finalized.extend(last);
        if let Some(message) = &mut trailing {
            message["content"][0]["providerOptions"]["mastra"]["tokenEstimate"] =
                memory::token_estimate("text", tail);
        }
        step["content"] = Value::Array(finalized);
        self.steps.push(step);
        self.timeline.extend([assistant, tool]);
        self.timeline.extend(trailing);
        if let Some(text) = injected {
            self.timeline.push(json!({"role":"user","content":[{"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":ctx.timestamp}}}]}));
        }
        payload
    }

    fn project(&self, ctx: &StreamContext, payload: &mut Value, step: &mut Value, new: &[&Value]) {
        let prior = self.timeline.iter().filter(|m| m["role"] != "user");
        let current = step["response"]["messages"].take();
        let messages = prior
            .clone()
            .chain(current.as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        step["response"]["messages"] = json!(messages);
        payload["output"]["steps"] = json!(
            self.steps
                .iter()
                .chain(std::iter::once(&*step))
                .collect::<Vec<_>>()
        );
        let mut messages = ctx.messages(&self.timeline);
        if let Some(all) = messages["all"].as_array_mut() {
            all.extend(new.iter().copied().cloned());
        }
        if !self.steps.is_empty() {
            messages["user"] = json!([]);
        }
        messages["nonUser"] = json!(prior.chain(new.iter().copied()).collect::<Vec<_>>());
        payload["messages"] = messages;
    }

    pub(super) fn text(&self, ctx: &StreamContext, payload: &mut Value) {
        if self.steps.is_empty() {
            return;
        }
        let mut step = payload["output"]["steps"][0].take();
        let new = payload["messages"]["nonUser"].take();
        self.project(
            ctx,
            payload,
            &mut step,
            &new.as_array().into_iter().flatten().collect::<Vec<_>>(),
        );
    }

    pub(super) fn finish(&self, payload: &mut Value) {
        let mut total = Value::Null;
        for step in payload["output"]["steps"].as_array().into_iter().flatten() {
            total = sum_usage(&total, &step["usage"]);
        }
        payload["output"]["usage"] = total;
        if payload["stepResult"]["reason"] == "tool-calls" {
            let done = self
                .timeline
                .iter()
                .filter(|m| m["role"] != "user")
                .collect::<Vec<_>>();
            if let Some(all) = payload["messages"]["all"].as_array_mut() {
                for (msg, finished) in all.iter_mut().rev().take(2).zip(done.iter().rev()) {
                    *msg = (*finished).clone();
                }
            }
            payload["messages"]["nonUser"] = json!(done);
        }
    }
}

pub(super) fn pair(calls: &[Value], mut content: Vec<Value>) -> [Value; 2] {
    content.extend(calls.iter().map(call_part));
    [
        json!({"role":"assistant","content":content}),
        json!({"role":"tool","content":calls.iter().map(result_part).collect::<Vec<_>>()}),
    ]
}

fn call_part(call: &Value) -> Value {
    let mut part = json!({"type":"tool-call","toolCallId":call["toolCallId"],"toolName":call["toolName"],"input":call["args"]});
    if let Some(options) = call.get("providerMetadata") {
        part["providerOptions"] = options.clone();
    }
    part
}

fn output_call(call: &Value) -> Value {
    let mut output = call.clone();
    if let Some(fields) = output.as_object_mut() {
        fields.shift_remove("result");
    }
    output
}

fn result_part(call: &Value) -> Value {
    let mut part = call_part(call);
    part["type"] = json!("tool-result");
    part["output"] = json!({"type":"json","value":call["result"]});
    part
}

pub(super) fn call_token_estimates(call: &Value) -> Value {
    let mut estimates = json!({});
    for entry in [
        memory::token_estimate(
            "tool-call-name",
            call["toolName"].as_str().unwrap_or_default(),
        ),
        memory::token_estimate("tool-call-args-json", &call["args"].to_string()),
        memory::token_estimate(
            "tool-result-json",
            &mastra_memory::om::message::stringify_tool_result(&call["result"]),
        ),
    ] {
        if let Some(key) = entry["key"].as_str().map(str::to_owned) {
            estimates[key] = entry;
        }
    }
    json!({"tokenEstimate":estimates})
}

fn sum_usage(previous: &Value, current: &Value) -> Value {
    if previous.is_null() {
        return current.clone();
    }
    let mut total = current.clone();
    for key in [
        "inputTokens",
        "outputTokens",
        "totalTokens",
        "reasoningTokens",
        "cachedInputTokens",
    ] {
        if previous.get(key).is_none() && current.get(key).is_none() {
            continue;
        }
        let left = previous.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let right = current.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        total[key] = usage::js_number(left + right);
    }
    total
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{call_part, call_token_estimates, result_part, sum_usage};

    #[test]
    fn task_call_and_result_parts_keep_provider_item_identity() {
        let call = json!({
            "toolName":"task_write",
            "toolCallId":"call_1",
            "args":{"tasks":[]},
            "result":{"content":"saved"},
            "providerMetadata":{"openai":{"itemId":"fc_1"}}
        });
        let part = call_part(&call);
        assert_eq!(part["type"], "tool-call");
        assert_eq!(part["providerOptions"]["openai"]["itemId"], "fc_1");
        assert!(part["providerOptions"]["mastra"].is_null());
        assert_eq!(
            result_part(&call)["providerOptions"]["openai"]["itemId"],
            "fc_1"
        );
        assert_eq!(result_part(&call)["output"]["value"], call["result"]);
    }

    #[test]
    fn tool_call_token_estimates_match_v8_shapes() {
        let invocation = json!({"toolName":"task_write","args":{"tasks":[]}});
        let estimates = call_token_estimates(&invocation);
        assert_eq!(
            estimates["tokenEstimate"]
                .as_object()
                .map(serde_json::Map::len),
            Some(3)
        );
        assert!(
            estimates["tokenEstimate"]
                .as_object()
                .is_some_and(|values| {
                    values.keys().any(|key| key.starts_with("tool-call-name:"))
                        && values
                            .keys()
                            .any(|key| key.starts_with("tool-call-args-json:"))
                        && values
                            .keys()
                            .any(|key| key.starts_with("tool-result-json:"))
                })
        );
    }

    #[test]
    fn usage_aggregates_numeric_totals_and_keeps_latest_raw_usage() {
        let previous = json!({
            "inputTokens":4,"outputTokens":2,"totalTokens":6,
            "reasoningTokens":0,"cachedInputTokens":0,
            "raw":{"raw":{"input_tokens":4,"output_tokens":2,"total_tokens":6}}
        });
        let current = json!({
            "inputTokens":4,"outputTokens":2,"totalTokens":6,
            "reasoningTokens":0,"cachedInputTokens":0,
            "raw":{"raw":{"input_tokens":4,"output_tokens":2,"total_tokens":6}}
        });
        let sum = sum_usage(&previous, &current);
        assert_eq!(sum["totalTokens"], 12);
        assert_eq!(sum["raw"], current["raw"]);
    }
}
