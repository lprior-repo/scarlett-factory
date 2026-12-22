use rig_core::providers::openai::responses_api::streaming::ResponsesEvent;
use rig_core::wire::WireEvent;
use scarlett_runtime::turn::responses_stream::StreamReducer;
use scarlett_runtime::turn::rig_boundary::{decode_anthropic_sse, decode_responses_sse};
use scarlett_runtime::turn::step_observer::NoObserver;

const MESSAGES_REPLY: &str = "\
event: message_start
data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"stop_reason\":null,\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}

event: content_block_start
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}

event: content_block_delta
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}

event: content_block_delta
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" there\"}}

event: content_block_stop
data: {\"type\":\"content_block_stop\",\"index\":0}

event: message_delta
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":4}}

event: message_stop
data: {\"type\":\"message_stop\"}

";

const RESPONSES_REPLY: &str = "\
event: response.created
data: {\"type\":\"response.created\",\"sequence_number\":0,\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"status\":\"in_progress\",\"output\":[]}}

event: response.output_text.delta
data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hi\",\"sequence_number\":2}

event: response.output_text.delta
data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\" there\",\"sequence_number\":3}

event: response.completed
data: {\"type\":\"response.completed\",\"sequence_number\":4,\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"status\":\"completed\",\"output\":[]}}

data: [DONE]

";

#[test]
fn messages_reply_decodes_to_known_events_in_order() {
    let events = decode_anthropic_sse(MESSAGES_REPLY.as_bytes());
    assert!(
        events
            .iter()
            .all(|event| matches!(event, WireEvent::Known(_)))
    );
    let kinds: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            WireEvent::Known(event) => event.fields["type"].as_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
        ]
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            WireEvent::Known(event) if event.fields["type"] == "content_block_delta" => {
                event.fields["delta"]["text"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hi there");
}

#[test]
fn responses_reply_decodes_text_deltas_and_stops_at_done() {
    let events = decode_responses_sse(RESPONSES_REPLY.as_bytes());
    assert!(
        events
            .iter()
            .all(|event| matches!(event, WireEvent::Known(_)))
    );
    let frames: Vec<&ResponsesEvent> = events
        .iter()
        .filter_map(|event| match event {
            WireEvent::Known(event) => Some(event),
            _ => None,
        })
        .collect();
    let delta_text: String = frames
        .iter()
        .filter_map(|event| match event {
            ResponsesEvent::Frame { kind, frame, .. } if kind == "response.output_text.delta" => {
                frame["delta"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .collect();
    assert_eq!(delta_text, "Hi there");
    assert!(matches!(frames.last(), Some(ResponsesEvent::Sentinel)));
    assert_eq!(frames.len(), 5);
}

#[test]
fn done_sentinel_ignores_later_completed_frames_and_preserves_incomplete_status() {
    const COMPLETED: &str = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_2\",\"status\":\"completed\",\"output\":[]}}\n\n";
    const INCOMPLETE: &str = "event: response.incomplete\ndata: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"resp_1\",\"status\":\"incomplete\",\"output\":[]}}\n\n";

    let observer = NoObserver;
    let mut reducer = StreamReducer::new();
    reducer
        .push(format!("data: [DONE]\n\n{COMPLETED}").as_bytes(), &observer)
        .expect("valid response frames");
    assert_eq!(reducer.finish(&observer), serde_json::json!({"output": []}));

    let mut reducer = StreamReducer::new();
    reducer
        .push(INCOMPLETE.as_bytes(), &observer)
        .expect("valid incomplete frame");
    reducer
        .push(b"data: [DONE]\n\n", &observer)
        .expect("valid done sentinel");
    reducer
        .push(COMPLETED.as_bytes(), &observer)
        .expect("later completed frame is ignored");
    assert_eq!(reducer.finish(&observer)["status"], "incomplete");
}
