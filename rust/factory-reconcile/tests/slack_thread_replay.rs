//! Replays `fixtures/slack_thread_capture.jsonl` (captured from the original JS under Node 20)
//! against `slack_thread::slack_thread_of`, including the chat-thread lookups each run makes.

use async_trait::async_trait;
use factory_reconcile::slack_thread::{
    ChannelLookup, LinkedChannel, RequestChannel, RunRequest, slack_thread_of,
};
use serde_json::{Value, json};
use std::error::Error;
use tokio::sync::Mutex;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/slack_thread_capture.jsonl");

/// The capture writes a removed key as `{"$undefined": true}`.
fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null() && **value != json!({"$undefined": true}))
}

fn request_of(input: &Value) -> Result<RunRequest, Box<dyn Error>> {
    let channel = match present(input.get("channel")) {
        None => None,
        Some(channel) => Some(RequestChannel {
            platform: channel["platform"].as_str().ok_or("platform")?.to_owned(),
            thread_id: channel["threadId"].as_str().ok_or("threadId")?.to_owned(),
        }),
    };
    let controller_thread_id = present(input.get("controller"))
        .and_then(|controller| controller.get("threadId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(RunRequest {
        channel,
        controller_thread_id,
    })
}

/// What the capture's `deps.channels` resolves to for the run.
enum Linked {
    Absent,
    Resolves(Option<LinkedChannel>),
}

fn linked_of(input: &Value) -> Result<Linked, Box<dyn Error>> {
    let linked = input.get("linked").ok_or("missing linked")?;
    match linked["kind"].as_str().ok_or("kind")? {
        "absent" => Ok(Linked::Absent),
        "undefined" => Ok(Linked::Resolves(None)),
        "returns" => match &linked["value"] {
            Value::Null => Ok(Linked::Resolves(None)),
            value => Ok(Linked::Resolves(Some(LinkedChannel {
                platform: value["channel"]["platform"]
                    .as_str()
                    .ok_or("platform")?
                    .to_owned(),
                chat_thread_id: value["render"]["chatThread"]["id"]
                    .as_str()
                    .ok_or("chatThread id")?
                    .to_owned(),
            }))),
        },
        other => Err(format!("unknown kind {other}").into()),
    }
}

/// A channel lookup that answers with the capture's value and records each thread it is asked for.
struct Fake {
    linked: Option<LinkedChannel>,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl ChannelLookup for Fake {
    async fn linked_channel_for_thread(&self, thread_id: &str) -> Option<LinkedChannel> {
        self.calls.lock().await.push(thread_id.to_owned());
        self.linked.clone()
    }
}

#[tokio::test]
async fn slack_thread_of_matches_js() -> TestResult {
    let mut checked = 0_usize;
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let row: Value = serde_json::from_str(line)?;
        let input = row.get("input").ok_or("missing input")?;
        let request = request_of(input)?;
        let fake = match linked_of(input)? {
            Linked::Absent => None,
            Linked::Resolves(linked) => Some(Fake {
                linked,
                calls: Mutex::new(Vec::new()),
            }),
        };
        let lookup = fake.as_ref().map(|fake| fake as &dyn ChannelLookup);
        let actual = slack_thread_of(&request, lookup).await;
        let expected = match &row["output"] {
            Value::Null => None,
            output => Some(output["threadId"].as_str().ok_or("threadId")?.to_owned()),
        };
        assert_eq!(actual, expected, "input {input}");
        let calls = match &fake {
            Some(fake) => fake.calls.lock().await.clone(),
            None => Vec::new(),
        };
        let expected_calls: Vec<String> = row["calls"]
            .as_array()
            .ok_or("calls")?
            .iter()
            .map(|call| call.as_str().map(str::to_owned).ok_or("call"))
            .collect::<Result<_, _>>()?;
        assert_eq!(calls, expected_calls, "lookups for {input}");
        checked += 1;
    }
    assert_eq!(checked, 125, "fixture rows");
    Ok(())
}
