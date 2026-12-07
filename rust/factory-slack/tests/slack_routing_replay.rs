#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_handlers.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js` `createHandlers`, with a recording Mastra
//! memory store, Slack adapter, and gate). Capture method: rust/MAP.md
//! ("factory-slack"). Compared: the default-handler run, thread patches,
//! reactions, typing acks, pre-dispatch and gate posts, and internal-thread
//! lookups. Not compared: the `sets` (request-context writes), which are
//! session bookkeeping outside the routing decision.
use std::cell::{Cell, RefCell};

use factory_slack::connect::StoreError;
use factory_slack::event::EARLY_TYPING_STATUS;
use factory_slack::slack_routing::{
    GateOutcome, Inbound, Route, route_direct_message, route_mention, route_subscribed,
};
use factory_slack::slack_threads::{InternalThread, Reactions, ThreadMemory, set_thread_muted};
use serde_json::{Map, Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_handlers.jsonl");

#[derive(Default)]
struct Recorder {
    patches: RefCell<Vec<Value>>,
    reactions: RefCell<Vec<String>>,
}

impl ThreadMemory for Recorder {
    fn patch_metadata(&self, id: &str, metadata: Map<String, Value>) -> Result<(), StoreError> {
        self.patches
            .borrow_mut()
            .push(json!({ "id": id, "metadata": metadata }));
        Ok(())
    }
}

impl Reactions for Recorder {
    fn add_reaction(&self, _message_id: &str, name: &str) -> Result<(), StoreError> {
        self.reactions.borrow_mut().push(name.to_owned());
        Ok(())
    }
}

fn internal_from(value: &Value) -> Option<InternalThread> {
    if value.is_null() {
        return None;
    }
    Some(InternalThread {
        id: value["id"].as_str().unwrap().to_owned(),
        metadata: value["metadata"].as_object().unwrap().clone(),
    })
}

fn observed(input: &Value) -> (Value, usize, Option<bool>) {
    let text = input["text"].as_str().unwrap();
    let raw_text = input["raw_text"].as_str();
    let inbound = Inbound {
        text,
        raw_text,
        is_mention: input["is_mention"].as_bool().unwrap(),
        typing_status: input["typing_status"].as_bool().unwrap(),
    };
    let subscribed = input["subscribed"].as_bool().unwrap();
    let gate = if input["gate_link"].as_bool().unwrap() {
        GateOutcome::Pass
    } else {
        GateOutcome::Stop
    };
    let internal = internal_from(&input["internal"]);
    let lookups = Cell::new(0_usize);

    let route = match input["handler"].as_str().unwrap() {
        "onSubscribedMessage" => route_subscribed(
            inbound,
            || {
                lookups.set(lookups.get() + 1);
                internal.clone()
            },
            || gate,
        ),
        "onMention" => route_mention(inbound, subscribed, || gate),
        "onDirectMessage" => route_direct_message(inbound, subscribed, || gate),
        other => panic!("unknown handler {other}"),
    };

    let (observed, marked) = record_route(&route);
    (observed, lookups.get(), marked)
}

/// Replays the side effects a route performs and records them as the JSON
/// shape the fixtures capture, plus the `mark_new_channel` flag when dispatched.
fn record_route(route: &Route) -> (Value, Option<bool>) {
    let recorder = Recorder::default();
    let mut default_handler = false;
    let mut typing = Vec::new();
    let mut posts = 0;
    let mut marked = None;
    match route {
        Route::Ignore => {}
        Route::SetMuted { internal, muted } => {
            set_thread_muted(&recorder, &recorder, internal, "msg", *muted).unwrap();
        }
        Route::PreDispatchError | Route::GateStopped => posts = 1,
        Route::Dispatch {
            ack,
            mark_new_channel,
        } => {
            default_handler = true;
            if *ack {
                typing.push(json!(EARLY_TYPING_STATUS));
            }
            marked = Some(*mark_new_channel);
        }
    }
    let observed = json!({
        "default_handler": default_handler,
        "patches": recorder.patches.into_inner(),
        "reactions": recorder.reactions.into_inner(),
        "typing": typing,
        "posts": posts,
    });
    (observed, marked)
}

#[test]
fn routing_matches_captured_handlers() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let (observed, lookups, marked) = observed(&case["input"]);
        let expected = &case["expected"];
        for field in ["default_handler", "patches", "reactions", "typing", "posts"] {
            assert_eq!(observed[field], expected[field], "{name}: {field}");
        }
        assert_eq!(
            lookups as u64,
            expected["lookups"].as_u64().unwrap(),
            "{name}: lookups"
        );
        if let Some(mark) = marked {
            let other_writes = expected["sets"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|set| set.as_str() == Some("other"))
                .count();
            assert_eq!(
                other_writes,
                if mark { 2 } else { 1 },
                "{name}: channel mark"
            );
        }
        cases += 1;
    }
    assert_eq!(cases, 22, "fixture row count");
}
