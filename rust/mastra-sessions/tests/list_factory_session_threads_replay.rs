#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `listFactorySessionThreads` and its newest-thread sort against
//! `fixtures/list_factory_session_threads.json`, captured by running the installed
//! `@mastra/factory/dist/session/session-threads.js` under Node 20 with an in-memory controller
//! (throwaway script in `/tmp`, not kept).

use mastra_sessions::memory_resource::{list_factory_session_threads, newest_thread};
use mastra_sessions::{SessionIdentity, Thread, Visibility};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/list_factory_session_threads.json");

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_owned)
}

fn session(v: &Value) -> SessionIdentity {
    let visibility = match v["visibility"].as_str().unwrap() {
        "org" => Visibility::Org,
        "private" => Visibility::Private,
        other => panic!("unknown visibility {other}"),
    };
    SessionIdentity {
        session_id: text(v, "sessionId").unwrap(),
        user_id: text(v, "userId").unwrap(),
        factory_project_id: text(v, "factoryProjectId"),
        branch: text(v, "branch"),
        origin_session_id: text(v, "originSessionId"),
        visibility,
    }
}

#[test]
fn listing_and_newest_match_original_js() {
    let capture: Value = serde_json::from_str(FIXTURE).unwrap();
    for case in capture["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let id = &session(&case["session"]);
        let threads: Vec<Thread> = case["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| Thread {
                id: text(t, "id").unwrap(),
                resource_id: text(t, "resourceId"),
                updated_at_ms: t["updatedAtMs"].as_i64().unwrap(),
            })
            .collect();
        let own = threads.iter().find(|t| t.id == id.session_id).cloned();
        let stamped: Vec<Thread> = case["threads"]
            .as_array()
            .unwrap()
            .iter()
            .zip(&threads)
            .filter(|(raw, _)| raw["factorySessionId"].as_str() == Some(id.session_id.as_str()))
            .map(|(_, t)| t.clone())
            .collect();
        let legacy: Vec<Thread> = threads
            .iter()
            .filter(|t| t.resource_id.as_deref() == Some(id.session_id.as_str()))
            .cloned()
            .collect();
        let listed = list_factory_session_threads(
            id,
            own.as_ref(),
            case["runBound"].as_bool().unwrap(),
            &stamped,
            &legacy,
        );
        let listed_ids: Vec<&str> = listed.iter().map(|t| t.id.as_str()).collect();
        let expected: Vec<&str> = case["listedIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(listed_ids, expected, "{name}: listed ids");
        let newest = newest_thread(&listed).map(|t| t.id.as_str());
        assert_eq!(newest, case["newestId"].as_str(), "{name}: newest");
    }
}
