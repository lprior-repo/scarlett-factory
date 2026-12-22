#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use scarlett_runtime::slack::voice_clips::{CardChild, ClipReport, FailureCard, Fix, failure_card};
use scarlett_runtime::slack::voice_transcribe::{
    Attachment, CancellationToken, Choice, FactoryLookup, FactoryRef, Fetch, LookupFailed, Message,
    ProviderError, Sender, SpeechToText, transcribe_voice_clips_within,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_voice_transcribe.jsonl");

const TEST_TIMEOUT: Duration = Duration::from_secs(1);

const HANG_FOR: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
struct Selection {
    provider: String,
    model: String,
}

#[derive(Clone)]
enum Outcome {
    Transcript(Option<String>),
    Throw(ProviderError),
    Hang,
}

struct Replay {
    choice: Value,
    outcomes: Mutex<VecDeque<Outcome>>,
    choice_seen: Mutex<Value>,
    stt_calls: Mutex<Vec<Value>>,
    cancellation_result: Option<mpsc::Sender<bool>>,
    list_error: bool,
}

impl SpeechToText for Replay {
    type Selection = Selection;

    fn choose(
        &self,
        _sender: &Sender,
        _factory: Option<&FactoryRef>,
    ) -> Result<Choice<Selection>, LookupFailed> {
        if self.list_error {
            return Err(LookupFailed);
        }
        assert!(
            !self.choice.is_null(),
            "choose ran for a case where the JS made no model choice"
        );
        *self.choice_seen.lock().unwrap() = self.choice.clone();
        if let Some(error) = self.choice.get("error").and_then(Value::as_str) {
            return Ok(Choice::Unavailable(error.to_owned()));
        }
        Ok(Choice::Selected(Selection {
            provider: self.choice["provider"].as_str().unwrap().to_owned(),
            model: self.choice["model"].as_str().unwrap().to_owned(),
        }))
    }

    fn transcribe(
        &self,
        selection: &Self::Selection,
        audio: &[u8],
        mime_type: &str,
    ) -> Result<Option<String>, ProviderError> {
        self.transcribe_cancellable(selection, audio, mime_type, &CancellationToken::default())
    }

    fn transcribe_cancellable(
        &self,
        selection: &Self::Selection,
        audio: &[u8],
        mime_type: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<String>, ProviderError> {
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        self.stt_calls.lock().unwrap().push(json!({
            "size": audio.len(),
            "mime": mime_type,
            "provider": selection.provider,
            "model": selection.model,
        }));
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .expect("the JS made one provider call per captured outcome");
        match outcome {
            Outcome::Transcript(transcript) => Ok(transcript),
            Outcome::Throw(error) => Err(error),
            Outcome::Hang => {
                let cancelled = cancellation.wait_cancelled(HANG_FOR);
                if let Some(result) = &self.cancellation_result {
                    result.send(cancelled).unwrap();
                }
                Ok(None)
            }
        }
    }
}

struct Factories {
    run: Option<FactoryRef>,
    home: Option<FactoryRef>,
}

impl FactoryLookup for Factories {
    fn run(&self) -> Result<Option<FactoryRef>, LookupFailed> {
        Ok(self.run.clone())
    }

    fn home(&self) -> Option<FactoryRef> {
        self.home.clone()
    }
}

fn factory_ref(value: &Value) -> FactoryRef {
    FactoryRef {
        id: value["id"].as_str().unwrap().to_owned(),
        model_scope: value["modelScope"].as_str().map(str::to_owned),
    }
}

fn fetch_for(download: Option<&str>, bytes: usize) -> Option<Fetch> {
    match download {
        Some("ok") => Some(Arc::new(move || Some(vec![0u8; bytes]))),
        Some("fail") => Some(Arc::new(|| None)),
        _ => None,
    }
}

fn attachment(value: &Value) -> Attachment {
    let bytes = value
        .get("bytes")
        .and_then(Value::as_u64)
        .map_or(0, |n| usize::try_from(n).unwrap());
    Attachment {
        kind: value["type"].as_str().unwrap().to_owned(),
        name: value.get("name").and_then(Value::as_str).map(str::to_owned),
        url: value.get("url").and_then(Value::as_str).map(str::to_owned),
        size: value.get("size").and_then(Value::as_u64),
        mime_type: value
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_owned),
        fetch: fetch_for(value.get("download").and_then(Value::as_str), bytes),
    }
}

fn message(value: &Value) -> Message {
    Message {
        id: value["id"].as_str().unwrap().to_owned(),
        raw: value.get("raw").cloned().unwrap_or(Value::Null),
        text: value["text"].as_str().unwrap_or("").to_owned(),
        paragraphs: Vec::new(),
        attachments: value["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .map(attachment)
            .collect(),
    }
}

fn sender(value: &Value) -> Option<Sender> {
    value.as_object().map(|object| Sender {
        user_id: object["userId"].as_str().unwrap().to_owned(),
        org_id: object
            .get("orgId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn outcomes(case: &Value) -> VecDeque<Outcome> {
    let inputs = case["input"]["outcomes"].as_array().unwrap();
    let kinds = case["expected"]["kinds"].as_array().unwrap();
    let fragments = case["expected"]["fragments"].as_array().unwrap();
    inputs
        .iter()
        .enumerate()
        .map(|(index, outcome)| {
            if outcome.get("hang").is_some() {
                Outcome::Hang
            } else if outcome.get("throw").is_some() {
                Outcome::Throw(ProviderError {
                    kind: kinds[index].as_str().unwrap().to_owned(),
                    fragment: fragments[index].as_str().unwrap().to_owned(),
                })
            } else {
                Outcome::Transcript(
                    outcome
                        .get("transcript")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                )
            }
        })
        .collect()
}

fn fix_name(fix: Fix) -> &'static str {
    match fix {
        Fix::Settings => "settings",
        Fix::Retry => "retry",
        Fix::Shorter => "shorter",
        Fix::Rerecord => "rerecord",
        Fix::None => "none",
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

struct Observed {
    messages: Vec<Message>,
    report: ClipReport,
    stt_calls: Vec<Value>,
    choice_seen: Value,
}

fn run_case(case: &Value) -> Observed {
    let input = &case["input"];
    let replay = Arc::new(Replay {
        choice: case["expected"]["choice"].clone(),
        outcomes: Mutex::new(outcomes(case)),
        choice_seen: Mutex::new(Value::Null),
        stt_calls: Mutex::new(Vec::new()),
        cancellation_result: None,
        list_error: input.get("listError").and_then(Value::as_bool) == Some(true),
    });
    let adapter = (input.get("noCreds").and_then(Value::as_bool) != Some(true)).then_some(&replay);
    let factories = Factories {
        run: input.get("run").map(factory_ref),
        home: if input.get("homeThrows").and_then(Value::as_bool) == Some(true) {
            None
        } else {
            input.get("home").map(factory_ref)
        },
    };
    let mut messages: Vec<Message> = input["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(message)
        .collect();
    let sender = sender(&input["sender"]);
    let report = transcribe_voice_clips_within(
        &mut messages,
        sender.as_ref(),
        adapter,
        &factories,
        TEST_TIMEOUT,
    )
    .expect("the fixture has no run lookup failure");
    Observed {
        messages,
        report,
        stt_calls: replay.stt_calls.lock().unwrap().clone(),
        choice_seen: replay.choice_seen.lock().unwrap().clone(),
    }
}

fn message_json(message: &Message) -> Value {
    let formatted: Vec<Value> = message
        .paragraphs
        .iter()
        .map(|text| json!({"type": "paragraph", "children": [{"type": "text", "value": text}]}))
        .collect();
    json!({
        "text": message.text,
        "formatted": formatted,
        "attachments": message.attachments.len(),
    })
}

#[test]
fn transcribe_voice_clips_matches_captured_js() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let expected = &case["expected"];
        let observed = run_case(&case);

        assert_eq!(
            observed.report.transcribed,
            usize::try_from(expected["transcribed"].as_u64().unwrap()).unwrap(),
            "transcribed for {name}"
        );
        let failures: Vec<Value> = observed
            .report
            .failures
            .iter()
            .map(|failure| json!({"reason": failure.reason, "fix": fix_name(failure.fix)}))
            .collect();
        assert_eq!(
            Value::Array(failures),
            expected["failures"],
            "failures for {name}"
        );
        assert_eq!(
            observed
                .report
                .settings_factory_id
                .as_deref()
                .map_or(Value::Null, |id| json!(id)),
            expected["settingsFactoryId"],
            "settingsFactoryId for {name}"
        );
        let message_states: Vec<Value> = observed.messages.iter().map(message_json).collect();
        assert_eq!(
            Value::Array(message_states),
            expected["messages"],
            "messages for {name}"
        );
        assert_eq!(
            Value::Array(observed.stt_calls),
            expected["stt"],
            "provider calls for {name}"
        );
        assert_eq!(
            observed.choice_seen, expected["choice"],
            "model choice for {name}"
        );
        let card = if observed.report.failures.is_empty() {
            Value::Null
        } else {
            card_json(&failure_card(&observed.report, "mention me again", None))
        };
        assert_eq!(card, expected["card"], "card for {name}");
        cases += 1;
    }
    assert_eq!(cases, 33);
}

#[test]
fn timeout_cancels_a_cooperative_speech_to_text_request() {
    let (result, observed) = mpsc::channel();
    let replay = Arc::new(Replay {
        choice: json!({"provider": "openai", "model": "test-model"}),
        outcomes: Mutex::new(VecDeque::from([Outcome::Hang])),
        choice_seen: Mutex::new(Value::Null),
        stt_calls: Mutex::new(Vec::new()),
        cancellation_result: Some(result),
        list_error: false,
    });
    let adapter = Arc::clone(&replay);
    let factories = Factories {
        run: None,
        home: None,
    };
    let mut messages = vec![Message {
        id: "timeout".to_owned(),
        raw: Value::Null,
        text: String::new(),
        paragraphs: Vec::new(),
        attachments: vec![Attachment {
            kind: "audio".to_owned(),
            name: Some("audio_message.m4a".to_owned()),
            url: None,
            size: None,
            mime_type: Some("audio/mp4".to_owned()),
            fetch: Some(Arc::new(|| Some(vec![0; 4]))),
        }],
    }];
    let sender = Sender {
        user_id: "user".to_owned(),
        org_id: None,
    };
    let report = transcribe_voice_clips_within(
        &mut messages,
        Some(&sender),
        Some(&adapter),
        &factories,
        Duration::from_millis(250),
    )
    .expect("factory lookup succeeds");
    assert_eq!(report.transcribed, 0);
    assert_eq!(report.failures.len(), 1);
    assert!(
        report.failures[0]
            .reason
            .starts_with("Transcription timed out after ")
    );
    assert!(messages[0].text.is_empty());
    assert!(messages[0].attachments.is_empty());
    assert_eq!(replay.stt_calls.lock().unwrap().len(), 1);
    assert!(observed.recv_timeout(TEST_TIMEOUT).unwrap());
}
