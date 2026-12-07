#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_voice_clips.jsonl`, captured from the original JS
//! (`integrations/slack/voice-clips.js`: `voiceClipFailureCard`, with the
//! clip report produced by `transcribeVoiceClips`). Capture method:
//! rust/MAP.md ("factory-slack"). The batch-decision table below is derived
//! from `slack.js` (`acknowledgeReceipt`, `transcribeBatch`), not captured.

use factory_slack::voice_clips::{
    BatchDecision, CardChild, ClipFailure, ClipReport, FailureCard, Fix, batch_decision,
    failure_card, sends_early_typing,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_voice_clips.jsonl");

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
fn failure_card_matches_captured_js() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let failures = case["failures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|failure| ClipFailure {
                reason: failure["reason"].as_str().unwrap().to_owned(),
                fix: fix_of(failure["fix"].as_str().unwrap()),
            })
            .collect();
        let report = ClipReport {
            transcribed: 0,
            failures,
            settings_factory_id: case["settingsFactoryId"].as_str().map(str::to_owned),
        };
        let card = failure_card(&report, case["retryHint"].as_str().unwrap(), None);
        assert_eq!(
            card_json(&card),
            case["card"],
            "card mismatch for {}",
            case["name"]
        );
        cases += 1;
    }
    assert_eq!(cases, 20);
}

fn report(transcribed: usize, failing: usize) -> ClipReport {
    ClipReport {
        transcribed,
        failures: (0..failing)
            .map(|_| ClipFailure {
                reason: "x".to_owned(),
                fix: Fix::Retry,
            })
            .collect(),
        settings_factory_id: None,
    }
}

#[test]
fn batch_decision_follows_transcribe_batch() {
    let cases: [(&str, ClipReport, bool, bool, BatchDecision); 4] = [
        (
            "no failures proceeds silently",
            report(1, 0),
            false,
            false,
            BatchDecision {
                post_failure_card: false,
                proceed: true,
                clear_typing: false,
            },
        ),
        (
            "some clip transcribed proceeds after card",
            report(1, 1),
            false,
            false,
            BatchDecision {
                post_failure_card: true,
                proceed: true,
                clear_typing: false,
            },
        ),
        (
            "text in batch proceeds after card",
            report(0, 1),
            true,
            false,
            BatchDecision {
                post_failure_card: true,
                proceed: true,
                clear_typing: false,
            },
        ),
        (
            "nothing left stops and clears typing",
            report(0, 1),
            false,
            false,
            BatchDecision {
                post_failure_card: true,
                proceed: false,
                clear_typing: true,
            },
        ),
    ];
    for (name, clip_report, has_content, typing_disabled, expected) in cases {
        assert_eq!(
            batch_decision(&clip_report, has_content, typing_disabled),
            expected,
            "{name}"
        );
    }
}

#[test]
fn early_typing_respects_adapter_opt_out() {
    assert!(sends_early_typing(false));
    assert!(!sends_early_typing(true));
}
