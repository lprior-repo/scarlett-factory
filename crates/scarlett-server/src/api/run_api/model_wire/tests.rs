use super::super::models::Caller;
use super::*;
use rig_core::message::Origin;

fn request(document: Value) -> CompletionRequest {
    CompletionRequest {
        caller: Caller {
            org_id: "org".to_owned(),
            user_id: "user".to_owned(),
            project_id: "project".to_owned(),
            scope: super::super::super::contract::ProjectScope::new(
                "org",
                uuid::Uuid::nil(),
            ),
        },
        provider: "acme".to_owned(),
        model: "acme-large".to_owned(),
        document,
        structured_schema: None,
    }
}

fn user(text: &str) -> Value {
    json!({"role": "user", "content": [{"type": "text", "text": text}]})
}

#[test]
fn document_maps_without_an_empty_prompt() {
    let converted = rig_request(&request(json!({
        "system": "Be brief",
        "messages": [user("hi")],
        "max_output_tokens": 32,
        "temperature": 0.2,
        "top_p": 0.8,
        "stop_sequences": ["END"],
        "reasoning_effort": "high",
    })))
    .expect("request maps");
    assert_eq!(converted.chat_history.len(), 2);
    assert!(
        matches!(&*converted.chat_history[1], Message::User { content } if content[0].as_text() == Some("hi"))
    );
    assert_eq!(converted.max_tokens, Some(32));
    assert_eq!(
        converted.options.reasoning,
        Some(Reasoning::Effort(Effort::High))
    );
}

#[test]
fn tool_result_uses_the_matching_prior_call_name() {
    let converted = rig_request(&request(json!({
        "messages": [
            {"role": "assistant", "content": [{"type": "tool_call", "id": "call-1", "name": "lookup", "input": {"q": "rust"}}]},
            {"role": "tool", "tool_call_id": "call-1", "content": [{"type": "tool_result", "tool_call_id": "call-1", "content": [{"type": "text", "text": "found"}]}]}
        ]
    })))
    .expect("request maps");
    assert_eq!(converted.chat_history.len(), 2);
    let Message::User { content } = &*converted.chat_history[1] else {
        panic!("tool result must be a user message");
    };
    let UserContent::ToolResult(result) = &content[0] else {
        panic!("expected tool result");
    };
    assert_eq!(result.name.as_str(), "lookup");
    assert_eq!(result.call.wire(), "call-1");
}

#[test]
fn empty_tool_call_ids_are_rejected() {
    let error = rig_request(&request(json!({
        "messages": [{"role": "assistant", "content": [{"type": "tool_call", "id": "", "name": "lookup", "input": {}}]}]
    })))
    .expect_err("empty IDs must not be replaced with random UUIDs");
    assert_eq!(error.kind, "invalid_request");
}

#[test]
fn fragmented_tool_arguments_keep_their_raw_json_strings() {
    let mut projection = StreamProjection::new("acme".to_owned(), "acme-large".to_owned());
    let mut events = projection.push(Relayed::Item(Item::Event(StreamEvent::Start {
        part: rig_core::streaming::Part::new(0),
        kind: PartKind::ToolCall,
        name: Some(rig_core::message::ToolName::new("lookup").expect("tool name")),
    })));
    for fragment in ["{\"q\":", "\"rust\"}"] {
        events.extend(
            projection.push(Relayed::Item(Item::Event(StreamEvent::Arguments {
                part: rig_core::streaming::Part::new(0),
                json: fragment.to_owned(),
            }))),
        );
    }
    events.extend(projection.push(Relayed::Item(Item::Event(StreamEvent::End {
        part: rig_core::streaming::Part::new(0),
        content: AssistantContent::tool_call(
            "call-1",
            rig_core::message::ToolName::new("lookup").expect("tool name"),
            json!({"q": "rust"}),
        ),
    }))));
    let values = events
        .into_iter()
        .map(|event| event.expect("event"))
        .collect::<Vec<_>>();
    let arguments = values
        .iter()
        .filter_map(|event| event["tool_call"]["arguments"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(arguments, ["{\"q\":", "\"rust\"}"]);
    assert!(values.iter().any(|event| {
        event["tool_call"]["id"] == "call-1"
            && event["tool_call"]["name"] == "lookup"
            && event["tool_call"]["arguments"].is_null()
    }));
}

#[test]
fn reply_maps_to_completion_with_usage() {
    let reply = CompletionResponse::new(
        vec![AssistantContent::text("Hello")],
        Usage::new()
            .input_tokens(200)
            .output_tokens(30)
            .cached_input_tokens(50)
            .cache_creation_input_tokens(100)
            .reasoning_tokens(20),
        Origin::new("openai_chat_completions", "acme", "acme-large"),
        Value::Null,
    );
    let reply = reply.with_finish_reason(FinishReason::Stop);
    let completion = completion("acme", "acme-large", &reply, false).expect("reply maps");
    assert_eq!(
        completion.response["content"],
        json!([{"type": "text", "text": "Hello"}])
    );
    assert_eq!(completion.response["usage"]["input"], 50);
    assert_eq!(completion.response["usage"]["output"], 10);
    assert_eq!(completion.response["finish_reason"], "stop");
}

#[test]
fn structured_replies_return_the_parsed_output_object() {
    let reply = CompletionResponse::new(
        vec![AssistantContent::text("{\"answer\":42}")],
        Usage::new(),
        Origin::new("openai_chat_completions", "acme", "acme-large"),
        Value::Null,
    );
    let completion = completion("acme", "acme-large", &reply, true).expect("reply maps");
    assert_eq!(completion.output, Some(json!({"answer": 42})));
}

#[test]
fn stream_projects_deltas_usage_and_one_terminal_response() {
    let mut projection = StreamProjection::new("acme".to_owned(), "acme-large".to_owned());
    let origin = Origin::new("openai_chat_completions", "acme", "acme-large");
    let mut events = projection.push(Relayed::Origin(origin.clone()));
    events.extend(
        projection.push(Relayed::Item(Item::Event(StreamEvent::Text {
            part: rig_core::streaming::Part::new(0),
            text: "Hello".to_owned(),
        }))),
    );
    events.extend(projection.push(Relayed::Usage(
        Usage::new().input_tokens(4).output_tokens(2),
    )));
    let response = CompletionResponse::new(
        vec![AssistantContent::text("Hello")],
        Usage::new().input_tokens(4).output_tokens(2),
        origin,
        Value::Null,
    );
    events.extend(projection.push(Relayed::Done(Arc::new(response))));
    events.extend(projection.finish());
    let values = events
        .into_iter()
        .map(|event| event.expect("event"))
        .collect::<Vec<_>>();
    assert_eq!(
        values
            .iter()
            .filter(|event| event["type"] == "started")
            .count(),
        1
    );
    assert!(values.iter().any(|event| event["type"] == "text_delta"));
    assert!(values.iter().any(|event| event["type"] == "usage"));
    assert_eq!(
        values
            .iter()
            .filter(|event| event["type"] == "ended")
            .count(),
        1
    );
}
