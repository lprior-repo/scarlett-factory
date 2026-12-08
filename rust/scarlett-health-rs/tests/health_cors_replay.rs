#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/health_cors.json`, captured from the original JS: `GET /health` and
//! `OPTIONS /health` through `createHonoServer` from the installed `@mastra/deployer`, with
//! the factory's auth-enabled server config (`auth` set, `cors` = the MCP CORS options), via
//! `app.request` under Node 20. Capture method: rust/MAP.md ("health and CORS").

use axum::body::to_bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use scarlett_health_rs::{get, options};
use serde_json::Value;
use std::collections::BTreeMap;

const FIXTURES: &str = include_str!("fixtures/health_cors.json");

fn header_map(pairs: &Value) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs.as_object().unwrap() {
        map.insert(
            name.parse::<HeaderName>().unwrap(),
            HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
        );
    }
    map
}

#[tokio::test]
async fn health_and_cors_match_original_js() {
    let fixture: Value = serde_json::from_str(FIXTURES).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 5);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let request = header_map(&case["headers"]);
        let response = match case["method"].as_str().unwrap() {
            "GET" => get(&request),
            "OPTIONS" => options(&request),
            other => panic!("unexpected method {other} in {name}"),
        };
        assert_eq!(
            response.status().as_u16(),
            case["status"].as_u64().unwrap() as u16,
            "{name}: status"
        );
        let headers: BTreeMap<String, String> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap().to_owned()))
            .collect();
        let expected: BTreeMap<String, String> = case["headers_out"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect();
        assert_eq!(headers, expected, "{name}: headers");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            body.as_ref(),
            case["body"].as_str().unwrap().as_bytes(),
            "{name}: body"
        );
    }
}
