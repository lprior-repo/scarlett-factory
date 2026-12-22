use serde_json::{Value, json};

use super::{decode_cursor, decode_cursor_query, github, gitlab};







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
