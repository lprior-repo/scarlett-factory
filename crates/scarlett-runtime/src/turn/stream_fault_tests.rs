//! Fault injection for the provider stream parsers: whatever a provider or a
//! gateway sends, and however the network splits it, the reducer returns a
//! reply or an error. It never panics, and splitting never changes the result.

use proptest::prelude::*;
use serde_json::{Value, json};

use crate::turn::responses_stream::StreamReducer;
use crate::turn::step_observer::StepObserver;
use crate::turn::turn_wire::WireKind;

struct Silent;

impl StepObserver for Silent {
    fn event(&self, _event: &Value) {}
}

fn junk() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        "\\PC{0,8}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec(
                (
                    prop_oneof![
                        Just("type"),
                        Just("text"),
                        Just("input"),
                        Just("thinking"),
                        Just("signature"),
                        Just("content")
                    ],
                    inner
                ),
                0..4
            )
            .prop_map(|fields| Value::Object(
                fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
            )),
        ]
    })
}

fn delta() -> impl Strategy<Value = Value> {
    prop_oneof![
        junk().prop_map(|v| json!({"type":"text_delta","text":v})),
        "\\PC{0,8}".prop_map(|v| json!({"type":"text_delta","text":v})),
        "\\PC{0,8}".prop_map(|v| json!({"type":"thinking_delta","thinking":v})),
        "\\PC{0,8}".prop_map(|v| json!({"type":"signature_delta","signature":v})),
        "[\\{\\}\":a1,]{0,8}".prop_map(|v| json!({"type":"input_json_delta","partial_json":v})),
        junk(),
    ]
}

fn anthropic_event() -> impl Strategy<Value = Value> {
    let index = 0_u64..4;
    prop_oneof![
        junk().prop_map(|content| json!({"type":"message_start",
            "message":{"id":"m","type":"message","content":content,"usage":{}}})),
        prop::collection::vec(junk(), 0..3).prop_map(|content| json!({"type":"message_start",
            "message":{"id":"m","type":"message","content":content,"usage":{}}})),
        (index.clone(), junk()).prop_map(|(index, block)| json!({
            "type":"content_block_start","index":index,"content_block":block})),
        (index.clone(), delta()).prop_map(|(index, delta)| json!({
            "type":"content_block_delta","index":index,"delta":delta})),
        index.prop_map(|index| json!({"type":"content_block_stop","index":index})),
        (junk(), junk()).prop_map(|(delta, usage)| json!({
            "type":"message_delta","delta":delta,"usage":usage})),
        Just(json!({"type":"message_stop"})),
        Just(json!({"type":"ping"})),
        junk(),
    ]
}

fn responses_event() -> impl Strategy<Value = Value> {
    prop_oneof![
        junk().prop_map(|r| json!({"type":"response.completed","response":r})),
        junk().prop_map(|r| json!({"type":"response.incomplete","response":r})),
        junk().prop_map(|r| json!({"type":"response.output_text.delta","delta":r})),
        junk().prop_map(|r| json!({"type":"response.failed","response":r})),
        junk(),
    ]
}

fn wire(events: &[Value]) -> Vec<u8> {
    events
        .iter()
        .flat_map(|event| format!("data: {event}\n\n").into_bytes())
        .collect()
}

fn reduce(kind: WireKind, chunks: &[&[u8]]) -> Result<Value, String> {
    let mut reducer = StreamReducer::for_provider(kind);
    for chunk in chunks {
        reducer.push(chunk, &Silent).map_err(|e| e.to_string())?;
    }
    reducer.require_complete(&Silent).map_err(|e| e.to_string())
}

fn split<'a>(bytes: &'a [u8], cuts: &[prop::sample::Index]) -> Vec<&'a [u8]> {
    let mut at: Vec<usize> = cuts.iter().map(|cut| cut.index(bytes.len() + 1)).collect();
    at.extend([0, bytes.len()]);
    at.sort_unstable();
    at.windows(2).map(|pair| &bytes[pair[0]..pair[1]]).collect()
}

fn cuts() -> impl Strategy<Value = Vec<prop::sample::Index>> {
    prop::collection::vec(any::<prop::sample::Index>(), 0..12)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    #[test]
    fn anthropic_streams_never_panic_and_ignore_chunking(
        events in prop::collection::vec(anthropic_event(), 0..10),
        cuts in cuts(),
    ) {
        let mut bytes = wire(&[json!({"type":"message_start",
            "message":{"id":"m","type":"message","content":["x", 1, []],"usage":{}}})]);
        bytes.extend(wire(&events));
        prop_assert_eq!(
            reduce(WireKind::Anthropic, &[&bytes]),
            reduce(WireKind::Anthropic, &split(&bytes, &cuts))
        );
        let fresh = wire(&events);
        prop_assert_eq!(
            reduce(WireKind::Anthropic, &[&fresh]),
            reduce(WireKind::Anthropic, &split(&fresh, &cuts))
        );
    }

    #[test]
    fn responses_streams_never_panic_and_ignore_chunking(
        events in prop::collection::vec(responses_event(), 0..8),
        cuts in cuts(),
    ) {
        let bytes = wire(&events);
        prop_assert_eq!(
            reduce(WireKind::OpenAi, &[&bytes]),
            reduce(WireKind::OpenAi, &split(&bytes, &cuts))
        );
    }

    #[test]
    fn a_stream_cut_anywhere_before_its_end_is_never_a_reply(at in any::<prop::sample::Index>()) {
        let openai = wire(&[json!({"type":"response.completed",
            "response":{"id":"r","status":"completed","output":[]}})]);
        let anthropic = wire(&[
            json!({"type":"message_start","message":{"id":"m","type":"message","content":[],"usage":{}}}),
            json!({"type":"message_stop"}),
        ]);
        // The last two bytes are the blank line that ends the final event.
        for (kind, bytes) in [(WireKind::OpenAi, openai), (WireKind::Anthropic, anthropic)] {
            let cut = &bytes[..at.index(bytes.len() - 1)];
            prop_assert!(reduce(kind, &[cut]).is_err());
        }
    }
}

#[test]
fn a_provider_error_event_is_not_read_as_a_reply() {
    let bytes = wire(&[
        json!({"type":"message_start","message":{"id":"m","type":"message","content":[],"usage":{}}}),
        json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
    ]);
    let error = reduce(WireKind::Anthropic, &[&bytes]).unwrap_err();
    assert!(error.contains("invalid Anthropic stream"), "{error}");
}
