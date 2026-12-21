use serde_json::{Value, json};

use super::{decode_cursor, decode_cursor_query, github, gitlab};

const PIN: &str = include_str!("../../../../rust/parity/web-intake-read-original.json");

#[tokio::test]
async fn gitlab_rejects_foreign_sources_before_contacting_the_configured_server() {
    let pin: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/gitlab-intake-foreign-host.json"
    ))
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = super::super::gitlab::DirectGitLab::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "fixture",
    )
    .unwrap();
    let result = gitlab::list_items(&client, std::slice::from_ref(&pin["sourceId"]), None).await;
    assert_eq!(result.err().unwrap(), pin["body"]["failures"][0]["message"]);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn pin() -> Value {
    serde_json::from_str(PIN).unwrap()
}

fn recorded<'a>(pin: &'a Value, stage: &str, name: &str) -> &'a Value {
    pin[stage]["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap()
}

const GITHUB_ISSUE: &str = r#"{"number":103,"title":"acme/alpha #103","html_url":"https://github.com/acme/alpha/issues/103","user":{"login":"octocat"},"assignees":[{"login":"alice"}],"labels":["bug",{"name":"needs-triage"}],"comments":2,"created_at":"2026-02-01T03:04:05Z","updated_at":"2026-02-02T03:04:05Z","pull_request":null}"#;
const GITHUB_PULL: &str = r#"{"number":901,"title":"acme/alpha pull 1","html_url":"https://github.com/acme/alpha/pull/901","user":{"login":"octocat"},"assignees":[{"login":"alice"},{"login":null}],"requested_reviewers":[{"login":"bob"},{}],"labels":["bug",{"name":"drafts"},{"name":null}],"body":"  write tests  ","state":"open","draft":false,"merged":null,"merged_at":null,"mergeable":true,"base":{"ref":"main"},"head":{"ref":"feature"},"created_at":"2026-02-03T03:04:05Z","updated_at":"2026-02-04T03:04:05Z"}"#;
const GITLAB_ISSUE: &str = r##"{"id":11,"iid":7,"title":"Zeta broken","state":"opened","labels":["bug","urgent"],"assignee":{"name":"  Git Lab  ","username":"gitlab","id":1},"web_url":"http://127.0.0.1:4128/gitlab-local/zeta/-/issues/7","created_at":"2026-03-01T00:00:00.000Z","updated_at":"2026-03-02T00:00:00.000Z","labelDetails":[{"name":"urgent","color":"#c11"}]}"##;

fn github_items(pin: &Value, stage: &str, name: &str) -> Vec<Value> {
    recorded(pin, stage, name)["body"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["integrationId"] == "github")
        .cloned()
        .collect()
}

fn with_integration(item: serde_json::Map<String, Value>, integration: &str) -> Value {
    let mut item = item;
    let source = item.remove("source").unwrap();
    let mut external = serde_json::Map::new();
    external.insert(
        "integrationId".to_owned(),
        Value::String(integration.to_owned()),
    );
    external.extend(source.as_object().unwrap().clone());
    item.insert(
        "integrationId".to_owned(),
        Value::String(integration.to_owned()),
    );
    item.insert("externalSource".to_owned(), Value::Object(external));
    Value::Object(item)
}

#[test]
fn github_issue_and_pull_items_match_the_recording() {
    let pin = pin();
    let recorded = github_items(&pin, "github", "items_page_one");
    let issue: Value = serde_json::from_str(GITHUB_ISSUE).unwrap();
    let pull: Value = serde_json::from_str(GITHUB_PULL).unwrap();
    let mapped = [
        with_integration(
            github::issue_item(
                "f3000000-0000-4000-8000-000000000001",
                "5001".to_owned(),
                "acme/alpha",
                &issue,
            ),
            "github",
        ),
        with_integration(
            github::pull_item(
                "f3000000-0000-4000-8000-000000000001",
                "5001".to_owned(),
                "acme/alpha",
                &pull,
            ),
            "github",
        ),
    ];
    let expected: Vec<Value> = recorded
        .iter()
        .filter(|item| {
            item["externalSource"]["externalId"] == "5001:103"
                || item["externalSource"]["externalId"] == "5001:901"
        })
        .cloned()
        .collect();
    assert_eq!(mapped[0], expected[0]);
    assert_eq!(mapped[1], expected[1]);
}

#[test]
fn gitlab_issue_item_matches_the_recording() {
    let pin = pin();
    let recorded: Vec<Value> = recorded(&pin, "both", "items_gitlab_source_two")["body"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["integrationId"] == "gitlab")
        .cloned()
        .collect();
    let raw: Value = serde_json::from_str(GITLAB_ISSUE).unwrap();
    let normalized =
        scarlett_core::contracts::gitlab_api_issue_normalization::normalize_issue(raw).unwrap();
    let item = gitlab::issue_item(
        &normalized,
        "127.0.0.1:4128",
        "9901",
        "gitlab-local/zeta",
        "127.0.0.1:4128",
        "gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTAxIn0",
    );
    assert_eq!(with_integration(item, "gitlab"), recorded[0]);
}

#[test]
fn gitlab_blank_name_falls_back_to_username() {
    let pin = pin();
    let recorded: Vec<Value> = recorded(&pin, "both", "items_gitlab_source_two")["body"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["integrationId"] == "gitlab")
        .cloned()
        .collect();
    let raw: Value = serde_json::from_str(
        r#"{"id":12,"iid":8,"title":"Zeta blank name","state":"opened","labels":[],"assignee":{"name":"   ","username":"nameless","id":2},"web_url":"http://127.0.0.1:4128/gitlab-local/zeta/-/issues/8","created_at":"2026-03-03T00:00:00.000Z","updated_at":"2026-03-04T00:00:00.000Z"}"#,
    )
    .unwrap();
    let normalized =
        scarlett_core::contracts::gitlab_api_issue_normalization::normalize_issue(raw).unwrap();
    let item = gitlab::issue_item(
        &normalized,
        "127.0.0.1:4128",
        "9901",
        "gitlab-local/zeta",
        "127.0.0.1:4128",
        "gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiMTI3LjAuMC4xOjQxMjgiLCJwcm9qZWN0SWQiOiI5OTAxIn0",
    );
    assert_eq!(with_integration(item, "gitlab"), recorded[1]);
}

fn base64url(text: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
}

#[test]
fn repeated_valid_cursor_parameters_are_rejected() {
    let first = base64url(r#"{"github":"cursor"}"#);
    let second = base64url(r#"{"github":"other"}"#);
    assert_eq!(
        decode_cursor(Some(&first))
            .unwrap()
            .get("github")
            .map(String::as_str),
        Some("cursor")
    );
    assert_eq!(
        decode_cursor(Some(&second))
            .unwrap()
            .get("github")
            .map(String::as_str),
        Some("other")
    );

    let query = format!("cursor={first}&cursor={second}");
    assert!(matches!(
        decode_cursor_query(&query),
        Err(super::ListedError::Cursor)
    ));
}
fn cursor_decoding_matches_the_recorded_cases() {
    let pin = pin();
    for (name, cursor) in [
        ("items_invalid_cursor_text", "not-base64-json".to_owned()),
        ("items_invalid_cursor_array", base64url(r#"["github"]"#)),
        (
            "items_invalid_cursor_number_value",
            base64url(r#"{"github":2}"#),
        ),
        ("items_invalid_cursor_empty_key", base64url(r#"{"":"2"}"#)),
    ] {
        let entry = recorded(&pin, "github", name);
        assert_eq!(entry["status"], 400, "{name}");
        assert!(decode_cursor(Some(&cursor)).is_err(), "{name}");
    }
    for (name, cursor) in [
        ("items_cursor_padded", base64url(r#"{"github":1}"#) + "="),
        (
            "items_cursor_junk_char",
            "!!".to_owned() + &base64url(r#"{"github":1}"#) + "*",
        ),
        (
            "items_cursor_trailing_garbage",
            base64url(r#"{"github":1}"#) + "x",
        ),
    ] {
        let entry = recorded(&pin, "github", name);
        assert_eq!(entry["status"], 400, "{name}");
        assert!(decode_cursor(Some(&cursor)).is_err(), "{name}");
    }
    assert!(decode_cursor(None).unwrap().is_empty());
    assert!(decode_cursor(Some("")).unwrap().is_empty());
}

#[test]
fn provider_errors_match_the_recording() {
    let pin = pin();
    let forbidden = r#"{"message":"Resource not accessible by integration"}"#;
    let missing = r#"{"message":"Not Found","documentation_url":"https://docs.github.com/rest"}"#;
    assert_eq!(
        github::octokit_error_message(403, forbidden.as_bytes()),
        "Resource not accessible by integration"
    );
    assert_eq!(
        github::octokit_error_message(404, missing.as_bytes()),
        "Not Found - https://docs.github.com/rest"
    );
    let failures =
        recorded(&pin, "failing", "items_provider_forbidden")["body"]["failures"].clone();
    assert_eq!(
        failures,
        json!([{"integrationId":"github","message":"Resource not accessible by integration"}])
    );
    let missing = recorded(&pin, "failing2", "items_provider_missing")["body"]["failures"].clone();
    assert_eq!(
        missing,
        json!([{"integrationId":"github","message":"Not Found - https://docs.github.com/rest"}])
    );
    let kept =
        recorded(&pin, "failing2", "items_provider_missing_with_cursor")["body"]["nextCursor"]
            .clone();
    assert_eq!(kept, json!(base64url(r#"{"github":"9"}"#)));
}

#[test]
fn github_page_number_follows_parse_int() {
    assert_eq!(github::requested_page(None), 1);
    assert_eq!(github::requested_page(Some("2")), 2);
    assert_eq!(github::requested_page(Some("0")), 1);
    assert_eq!(github::requested_page(Some("1.9")), 1);
    assert_eq!(github::requested_page(Some("abc")), 1);
    assert_eq!(github::requested_page(Some("9007199254740993")), 1);
    assert_eq!(github::requested_page(Some("18446744073709551618")), 1);
    assert_eq!(github::requested_page(Some("-9223372036854775808")), 1);
    assert_eq!(github::requested_page(Some(" 3 ")), 3);
}
