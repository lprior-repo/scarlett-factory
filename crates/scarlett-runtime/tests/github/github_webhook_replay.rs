#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

use hmac::{Hmac, KeyInit, Mac};
use scarlett_core::contracts::github_subscription_keys::{
    parse_authorized_bots_env, resolve_authorized_bots,
};
use scarlett_runtime::github::classify::classify;
use scarlett_runtime::github::dispatch::{
    Action, Plan, PullRequestSubscription, SubscriptionData, plan,
};
use scarlett_runtime::github::identity::{GithubAppIdentity, is_factory_app_sender};
use scarlett_runtime::github::js::js_number_string;
use scarlett_runtime::github::request::{self, DeliveryHeaders};
use scarlett_runtime::github::sender::{CollaboratorPermissions, GithubContext};
use scarlett_runtime::github::verdict::requests_changes_verdict;
use serde_json::{Value, json};
use sha2_modern::Sha256;

const FIXTURES: &str = include_str!("fixtures/github_webhook.jsonl");

struct Permissions(serde_json::Map<String, Value>);

impl CollaboratorPermissions for Permissions {
    fn collaborator_permission(&self, _: f64, _: &str, login: &str) -> Option<String> {
        self.0.get(login).and_then(Value::as_str).map(str::to_owned)
    }
}

fn string_or_number(value: &Value) -> String {
    match value {
        Value::Number(number) => js_number_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        other => panic!("unexpected id value {other}"),
    }
}

fn subscriptions(input: &Value) -> Vec<PullRequestSubscription> {
    input["subscriptions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| PullRequestSubscription {
            id: string_or_number(&row["id"]),
            session_id: string_or_number(&row["sessionId"]),
            thread_id: row["threadId"].as_str().map(str::to_owned),
            data: SubscriptionData {
                source: row["data"]["source"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                repository_external_id: string_or_number(&row["data"]["repositoryExternalId"]),
                repository_slug: row["data"]["repositorySlug"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                change_request_id: string_or_number(&row["data"]["changeRequestId"]),
            },
        })
        .collect()
}

fn headers(input: &Value) -> DeliveryHeaders<'_> {
    DeliveryHeaders {
        event: input["headers"]["x-github-event"].as_str(),
        delivery_id: input["headers"]["x-github-delivery"].as_str(),
        signature: input["headers"]["x-hub-signature-256"].as_str(),
    }
}

fn github_signature(key: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(body);
    format!(
        "sha256={}",
        mac.finalize()
            .into_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

#[test]
fn github_webhook_authenticates_raw_bytes_before_utf8_json_parsing() {
    let body = b"{\"text\":\"\xff\"}";
    let lossy_body = String::from_utf8_lossy(body);
    let lossy_signature = github_signature("webhook-secret", lossy_body.as_bytes());
    let rejection = request::parse(
        Some("webhook-secret"),
        DeliveryHeaders {
            event: Some("push"),
            delivery_id: Some("delivery-1"),
            signature: Some(&lossy_signature),
        },
        body,
    )
    .unwrap_err();
    assert_eq!(rejection.status, 401);
    assert_eq!(
        rejection.body["message"],
        "Invalid GitHub webhook signature"
    );

    let raw_signature = github_signature("webhook-secret", body);
    let rejection = request::parse(
        Some("webhook-secret"),
        DeliveryHeaders {
            event: Some("push"),
            delivery_id: Some("delivery-1"),
            signature: Some(&raw_signature),
        },
        body,
    )
    .unwrap_err();
    assert_eq!(rejection.status, 400);
    assert_eq!(rejection.body["message"], "Malformed JSON payload");
}

#[test]
fn verdict_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"verdict""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let body = case["input"]["body"].as_str();
        assert_eq!(
            requests_changes_verdict(body),
            case["expected"].as_bool().unwrap(),
            "{case}"
        );
    }
}

#[test]
fn app_sender_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"app_sender""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let sender = case["input"]["sender"].as_str();
        let slug = case["input"]["slug"].as_str();
        assert_eq!(
            is_factory_app_sender(sender, slug),
            case["expected"].as_bool().unwrap(),
            "{case}"
        );
    }
}

#[test]
fn bots_env_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"bots_env""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let parsed = parse_authorized_bots_env(case["input"]["value"].as_str())
            .map(|bots| bots.into_iter().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(json!(parsed), case["expected"], "{case}");
    }
}

#[test]
fn resolve_bots_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"resolve_bots""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let extra: Vec<&str> = case["input"]["extra"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let bots = resolve_authorized_bots(&extra);
        assert_eq!(json!(bots), case["expected"], "{case}");
    }
}

#[test]
fn classify_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"classify""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let input = &case["input"];
        let payload = input["payload"]
            .as_object()
            .expect("payload object")
            .clone();
        let parsed = request::ParsedWebhook {
            event: input["event"].as_str().expect("event").to_owned(),
            delivery_id: "d-1".to_owned(),
            payload,
        };
        let expected = &case["expected"];
        match classify(&parsed) {
            None => assert!(expected.is_null(), "{case}"),
            Some(notification) => {
                assert_eq!(json!(notification.kind), expected["kind"], "{case}");
                assert_eq!(
                    json!(notification.priority.as_str()),
                    expected["priority"],
                    "{case}"
                );
                assert_eq!(json!(notification.summary), expected["summary"], "{case}");
                assert_eq!(json!(notification.terminal), expected["terminal"], "{case}");
                assert_eq!(json!(notification.action), expected["action"], "{case}");
            }
        }
    }
}

#[test]
fn handle_replays_original() {
    let mut session_dependent_cases = 0_usize;
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"handle""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let input = &case["input"];
        let expected = &case["expected"];
        let secret = input["secret"].as_str();
        let raw = input["body"].as_str().unwrap_or_default();
        let parsed = match request::parse(secret, headers(input), raw.as_bytes()) {
            Err(rejection) => {
                assert_eq!(rejection.status, expected["status"], "{case}");
                assert_eq!(rejection.body, expected["body"], "{case}");
                continue;
            }
            Ok(parsed) => parsed,
        };
        if !request::is_supported_event(&parsed.event) {
            assert_eq!(json!(202), expected["status"], "{case}");
            assert_eq!(request::acknowledged(true), expected["body"], "{case}");
            continue;
        }
        if input["controller"] != json!(true) {
            assert_eq!(request::acknowledged(false), expected["body"], "{case}");
            continue;
        }
        let github = &input["github"];
        let identity = GithubAppIdentity::new(github["slug"].as_str());
        let bots: Vec<&str> = github["authorizedBots"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let permissions = Permissions(
            github["permissions"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        let context = GithubContext {
            identity: &identity,
            slug: github["slug"].as_str(),
            extra_authorized_bots: &bots,
            permissions: &permissions,
        };
        let Some(notification) = classify(&parsed) else {
            assert_eq!(request::acknowledged(true), expected["body"], "{case}");
            continue;
        };
        let subs = subscriptions(input);
        match plan(
            &notification,
            &parsed.event,
            &parsed.delivery_id,
            &parsed.payload,
            &subs,
            Some(&context),
        ) {
            Plan::Ignored => {
                assert_eq!(request::acknowledged(true), expected["body"], "{case}");
                let rejected =
                    json!([{ "kind": notification.kind, "sender": notification.metadata.sender }]);
                assert_eq!(rejected, expected["rejected"], "{case}");
            }
            Plan::Dispatch {
                target,
                include_terminal,
                planned,
            } => {
                assert_eq!(request::acknowledged(false), expected["body"], "{case}");
                let listed: Vec<Value> = if subs.is_empty() {
                    vec![]
                } else {
                    vec![json!({
                        "target": {
                            "installationExternalId": target.installation_external_id,
                            "repositoryExternalId": target.repository_external_id,
                            "changeRequestId": target.change_request_id,
                        },
                        "includeTerminal": include_terminal,
                    })]
                };
                assert_eq!(json!(listed), expected["listed"], "{case}");
                let deliveries: Vec<_> = planned
                    .iter()
                    .filter_map(|item| match &item.action {
                        Action::Deliver { draft, .. } => Some(draft),
                        Action::SkipIgnoredFactoryComment => None,
                    })
                    .collect();
                let signals = expected["signals"].as_array().cloned().unwrap_or_default();
                let session_dependent = !expected["skipped"].as_array().is_none_or(Vec::is_empty)
                    || !expected["errors"].as_array().is_none_or(Vec::is_empty);
                if session_dependent {
                    session_dependent_cases += 1;
                    continue;
                }
                assert_eq!(deliveries.len(), signals.len(), "{case}");
                for (draft, signal) in deliveries.iter().zip(&signals) {
                    assert_eq!(json!(draft.kind), signal["signal"]["kind"], "{case}");
                    assert_eq!(json!(draft.summary), signal["signal"]["summary"], "{case}");
                    assert_eq!(
                        json!(draft.priority),
                        signal["signal"]["priority"],
                        "{case}"
                    );
                    assert_eq!(
                        json!(&*draft.payload),
                        signal["signal"]["payload"],
                        "{case}"
                    );
                    assert_eq!(
                        json!(draft.source_id),
                        signal["signal"]["sourceId"],
                        "{case}"
                    );
                    assert_eq!(
                        json!(draft.dedupe_key),
                        signal["signal"]["dedupeKey"],
                        "{case}"
                    );
                    assert_eq!(
                        json!(draft.coalesce_key),
                        signal["signal"]["coalesceKey"],
                        "{case}"
                    );
                    assert_eq!(
                        json!(draft.metadata),
                        signal["signal"]["metadata"],
                        "{case}"
                    );
                }
            }
        }
    }
    assert_eq!(
        session_dependent_cases, 3,
        "session-row cases stay adapter-owned (MAP.md)"
    );
}
