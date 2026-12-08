#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays the captured `issues` edit rows from `integrations/github/rules.js` through
//! `rules_ingest::ingest_issue_edited` with a fake store scripted per row. The fixture holds
//! the original's commit requests, statuses and reload count; this test checks the Rust side
//! produces the same without any GitHub or database call.

use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use factory_github::rules_ingest::context::issue_context;
use factory_github::rules_ingest::{
    IngestError, LinkedCard, MAX_STALE_ATTEMPTS, RuleCommit, RuleStorage, Verdict,
    ingest_issue_edited,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/github_rules_ingest.jsonl");
const ORG_ID: &str = "org-1";
const FACTORY_PROJECT_ID: &str = "proj-1";

/// A store that returns scripted commit statuses and fresh cards and records each request.
#[derive(Default)]
struct ScriptedStore {
    statuses: Mutex<Vec<RuleCommit>>,
    fresh: Mutex<Vec<Option<LinkedCard>>>,
    requests: Mutex<Vec<Value>>,
    gets: Mutex<usize>,
}

impl RuleStorage for ScriptedStore {
    type Error = Infallible;

    fn commit_rule_evaluation(
        &self,
        request: Value,
    ) -> impl Future<Output = Result<RuleCommit, Infallible>> + Send {
        self.requests.lock().expect("lock").push(request);
        let status = self.statuses.lock().expect("lock").remove(0);
        async move { Ok(status) }
    }

    fn get(
        &self,
        _org_id: &str,
        _id: &str,
    ) -> impl Future<Output = Result<Option<LinkedCard>, Infallible>> + Send {
        *self.gets.lock().expect("lock") += 1;
        // No scripted entry means the card is gone: the original's `get` returns null.
        let mut fresh = self.fresh.lock().expect("lock");
        let card = if fresh.is_empty() {
            None
        } else {
            fresh.remove(0)
        };
        async move { Ok(card) }
    }
}

/// Drives a future whose awaits all complete immediately, so no executor is needed.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("fake store future must complete immediately"),
    }
}

fn card(value: &Value) -> LinkedCard {
    LinkedCard {
        id: value["id"].as_str().expect("id").to_owned(),
        revision: value["revision"].as_i64().expect("revision"),
    }
}

fn status_of(name: &str) -> RuleCommit {
    match name {
        "committed" => RuleCommit::Committed,
        "replayed" => RuleCommit::Replayed,
        "missing" => RuleCommit::Missing,
        "stale" => RuleCommit::Stale,
        other => panic!("unknown commit status {other}"),
    }
}

#[test]
fn issue_edit_rows_match_the_original_requests_and_results() {
    for line in FIXTURE.lines().filter(|line| !line.trim().is_empty()) {
        let row: Value = serde_json::from_str(line).expect("fixture row");
        let scenario = row["scenario"].as_str().expect("scenario");
        let input = &row["input"];

        let store = ScriptedStore {
            statuses: Mutex::new(
                input["commitStatuses"]
                    .as_array()
                    .expect("statuses")
                    .iter()
                    .map(|name| status_of(name.as_str().expect("status")))
                    .collect(),
            ),
            fresh: Mutex::new(
                input["freshItems"]
                    .as_array()
                    .expect("fresh")
                    .iter()
                    .map(|item| Some(card(item)))
                    .collect(),
            ),
            ..ScriptedStore::default()
        };

        let parsed = &input["parsed"];
        let payload = &parsed["payload"];
        let context = issue_context(
            parsed["deliveryId"].as_str().expect("delivery"),
            payload,
            false,
            false,
        )
        .unwrap_or_else(|| panic!("{scenario}: context must build"));

        let verdict = if input["rule"].as_str() == Some("reject-issue-edited") {
            Verdict::Rejected {
                code: "policy",
                reason: "No title edits.",
            }
        } else {
            Verdict::Accepted
        };
        let linked = (!input["item"].is_null()).then(|| LinkedCard {
            id: input["item"]["id"].as_str().expect("item id").to_owned(),
            revision: input["item"]["revision"].as_i64().expect("item revision"),
        });
        let now = input["nowIso"].as_str().expect("now");

        let status = block_on(ingest_issue_edited(
            &store,
            ORG_ID,
            FACTORY_PROJECT_ID,
            &context,
            verdict,
            linked,
            now,
        ))
        .unwrap_or_else(|error| panic!("{scenario}: ingest failed: {error}"));

        assert_eq!(
            status.as_str(),
            row["result"]["status"].as_str().expect("result status"),
            "{scenario}: status"
        );
        assert_eq!(
            *store.gets.lock().expect("lock"),
            row["getCount"].as_u64().expect("getCount") as usize,
            "{scenario}: reload count"
        );
        assert_eq!(
            Value::Array(store.requests.lock().expect("lock").clone()),
            row["commitRequests"],
            "{scenario}: commit requests"
        );
    }
}

#[test]
fn a_revision_race_on_every_attempt_is_reported_after_the_cap() {
    let store = ScriptedStore {
        statuses: Mutex::new(vec![RuleCommit::Stale; MAX_STALE_ATTEMPTS]),
        fresh: Mutex::new(
            (1..MAX_STALE_ATTEMPTS)
                .map(|revision| {
                    Some(LinkedCard {
                        id: "wi-9".to_owned(),
                        revision: revision as i64 + 3,
                    })
                })
                .collect(),
        ),
        ..ScriptedStore::default()
    };
    let context = issue_context(
        "delivery-1",
        &json!({
            "action": "edited",
            "installation": { "id": 7 },
            "repository": { "full_name": "acme/widgets" },
            "issue": { "number": 9, "html_url": "https://github.com/acme/widgets/issues/9" },
            "sender": { "login": "alice", "type": "User" }
        }),
        false,
        false,
    )
    .expect("context");

    let result = block_on(ingest_issue_edited(
        &store,
        ORG_ID,
        FACTORY_PROJECT_ID,
        &context,
        Verdict::Accepted,
        Some(LinkedCard {
            id: "wi-9".to_owned(),
            revision: 3,
        }),
        "2026-01-02T03:04:05.000Z",
    ));

    match result {
        Err(IngestError::RevisionRaces { ingress }) => assert_eq!(ingress, "7:delivery-1"),
        other => panic!("expected revision-race error, got {other:?}"),
    }
    assert_eq!(
        store.requests.lock().expect("lock").len(),
        MAX_STALE_ATTEMPTS,
        "one commit per attempt"
    );
}
