#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_internal_thread.jsonl`, captured from the original JS
//! (`integrations/slack/slack.js`: `findInternalThread`).
//! Capture method: rust/MAP.md ("factory-slack").

use std::cell::RefCell;

use factory_slack::internal_thread::{
    ChannelThread, StoredThread, ThreadListing, find_internal_thread,
};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_internal_thread.jsonl");

/// Records each call and answers with the fixture's rows, as the store would.
struct Listing {
    rows: Vec<StoredThread>,
    calls: RefCell<Vec<Vec<(String, String)>>>,
}

impl ThreadListing for Listing {
    fn list_first_by_metadata(&self, metadata: &[(&str, &str)]) -> Option<StoredThread> {
        self.calls.borrow_mut().push(
            metadata
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        );
        self.rows.first().cloned()
    }
}

#[test]
fn internal_thread_matches_original() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        let expected = &case["expected"];

        let thread_json = &input["thread"];
        let thread = ChannelThread {
            adapter_name: thread_json["adapter"]["name"].as_str().unwrap(),
            thread_id: thread_json["id"].as_str().unwrap(),
            channel_id: thread_json["channelId"].as_str().unwrap(),
        };
        let rows: Vec<StoredThread> = input["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| StoredThread {
                id: row["id"].as_str().unwrap().to_owned(),
                resource_id: row["resourceId"].as_str().unwrap().to_owned(),
            })
            .collect();
        let listing = Listing {
            rows,
            calls: RefCell::new(Vec::new()),
        };
        let store: Option<&dyn ThreadListing> = match input["store"].as_str().unwrap() {
            "rows" => Some(&listing),
            "none" | "nostore" => None,
            other => panic!("{name}: unknown store {other}"),
        };

        let found = find_internal_thread(store, &thread);

        let expected_result = &expected["result"];
        match expected_result.as_object() {
            Some(row) => {
                let want = StoredThread {
                    id: row["id"].as_str().unwrap().to_owned(),
                    resource_id: row["resourceId"].as_str().unwrap().to_owned(),
                };
                assert_eq!(found, Some(want), "{name}");
            }
            None => assert_eq!(found, None, "{name}"),
        }

        let calls = listing.calls.borrow();
        let want_calls = expected["calls"].as_array().unwrap();
        assert_eq!(calls.len(), want_calls.len(), "{name}: call count");
        for (got, want) in calls.iter().zip(want_calls) {
            let metadata = want["filter"]["metadata"].as_object().unwrap();
            assert_eq!(want["perPage"].as_u64(), Some(1), "{name}");
            let want_pairs: Vec<(String, String)> = metadata
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                .collect();
            let mut got = got.clone();
            got.sort();
            let mut want_pairs = want_pairs;
            want_pairs.sort();
            assert_eq!(got, want_pairs, "{name}: filter");
        }
        cases += 1;
    }
    assert_eq!(cases, 4, "fixture row count changed");
}
