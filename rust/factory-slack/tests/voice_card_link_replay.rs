#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_voice_card_link.jsonl`, captured from the original
//! JS (`integrations/slack/voice-clips.js`) with `MASTRACODE_PUBLIC_URL` set:
//! the settings link is `Actions([LinkButton(…)])` in the card, and a run
//! factory lookup that throws rejects `transcribeVoiceClips`. Capture method:
//! rust/MAP.md ("factory-slack").

use std::sync::Arc;

use factory_slack::links::{factory_ui_origin, voice_settings_link};
use factory_slack::voice_clips::{
    CardChild, ClipFailure, ClipReport, FailureCard, Fix, failure_card,
};
use factory_slack::voice_transcribe::{
    Attachment, Choice, FactoryLookup, FactoryRef, LookupFailed, Message, ProviderError, Sender,
    SpeechToText, transcribe_voice_clips,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_voice_card_link.jsonl");

fn fix_of(value: &str) -> Fix {
    match value {
        "settings" => Fix::Settings,
        "retry" => Fix::Retry,
        "shorter" => Fix::Shorter,
        "rerecord" => Fix::Rerecord,
        "none" => Fix::None,
        other => panic!("unknown fix {other}"),
    }
}

fn card_json(card: &FailureCard) -> Value {
    let children: Vec<Value> = card
        .children
        .iter()
        .map(|child| match child {
            CardChild::Text(content) => json!({"type": "text", "content": content}),
            CardChild::Actions(buttons) => {
                let buttons: Vec<Value> = buttons
                    .iter()
                    .map(|button| json!({"type": "link-button", "url": button.url, "label": button.label}))
                    .collect();
                json!({"type": "actions", "children": buttons})
            }
        })
        .collect();
    json!({"type": "card", "title": card.title, "children": children})
}

#[test]
fn settings_card_matches_captured_js() {
    let mut cards = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        if case["kind"] != "card" {
            continue;
        }
        let input = &case["input"];
        let failures = input["failures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|failure| ClipFailure {
                reason: failure["reason"].as_str().unwrap().to_owned(),
                fix: fix_of(failure["fix"].as_str().unwrap()),
            })
            .collect();
        let settings_factory_id = input["settingsFactoryId"].as_str().map(str::to_owned);
        let origin = factory_ui_origin(input["origin"].as_str());
        let settings_url = settings_factory_id
            .as_deref()
            .and_then(|id| voice_settings_link(origin.as_deref(), id));
        let report = ClipReport {
            transcribed: 0,
            failures,
            settings_factory_id,
        };
        let card = failure_card(&report, "mention me again", settings_url);
        assert_eq!(
            card_json(&card),
            case["expected"]["card"],
            "card for {}",
            case["name"]
        );
        cards += 1;
    }
    assert_eq!(cards, 6);
}

/// Speech-to-text double for the run-failure case. The run lookup fails
/// before any model choice or provider call, so reaching either is a bug.
struct Unreached;

impl SpeechToText for Unreached {
    type Selection = ();

    fn choose(
        &self,
        _sender: &Sender,
        _factory: Option<&FactoryRef>,
    ) -> Result<Choice<()>, LookupFailed> {
        panic!("model choice ran after the run factory lookup failed");
    }

    fn transcribe(
        &self,
        _selection: &(),
        _audio: &[u8],
        _mime_type: &str,
    ) -> Result<Option<String>, ProviderError> {
        panic!("provider call ran after the run factory lookup failed");
    }
}

struct RunThrows;

impl FactoryLookup for RunThrows {
    fn run(&self) -> Result<Option<FactoryRef>, LookupFailed> {
        Err(LookupFailed)
    }

    fn home(&self) -> Option<FactoryRef> {
        None
    }
}

#[test]
fn run_factory_lookup_failure_rejects_batch() {
    // The captured case `run factory lookup throws rejects the batch`: a
    // recorded slack_audio clip with credentials present.
    let mut messages = vec![Message {
        id: "m1".to_owned(),
        raw: json!({"files": [{"subtype": "slack_audio", "url_private": "u1"}]}),
        text: String::new(),
        paragraphs: Vec::new(),
        attachments: vec![Attachment {
            kind: "file".to_owned(),
            name: None,
            url: Some("u1".to_owned()),
            size: Some(100),
            mime_type: Some("audio/webm".to_owned()),
            fetch: Some(Arc::new(|| Some(vec![0u8; 100]))),
        }],
    }];
    let sender = Sender {
        user_id: "user_1".to_owned(),
        org_id: None,
    };
    let adapter = Arc::new(Unreached);
    let result = transcribe_voice_clips(&mut messages, Some(&sender), Some(&adapter), &RunThrows);
    assert!(result.is_err(), "a failed run lookup must reject the batch");
}

#[test]
fn captured_run_factory_failure_is_a_rejection() {
    let case = FIXTURES
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|case| case["kind"] == "run-factory-failure")
        .expect("the fixture captures the run factory rejection");
    assert_eq!(case["input"]["run"], "throws");
    assert_eq!(case["expected"]["rejected"]["message"], "run lookup down");
}
