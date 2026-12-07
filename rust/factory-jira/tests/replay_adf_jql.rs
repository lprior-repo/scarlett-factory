//! Replays the JS-captured fixtures for ADF text conversion and intake JQL.

use factory_jira::adf::{adf_to_text, text_to_adf};
use factory_jira::jql::{JqlScope, build_intake_jql};
use serde_json::Value;

fn cases(raw: &str) -> Vec<Value> {
    let parsed: Option<Vec<Value>> = serde_json::from_str(raw).ok();
    assert!(parsed.is_some(), "fixture must be a JSON array");
    parsed.unwrap_or_default()
}

fn field<'a>(case: &'a Value, key: &str) -> &'a Value {
    assert!(
        case.get(key).is_some(),
        "fixture case missing `{key}`: {case}"
    );
    case.get(key).unwrap_or(&Value::Null)
}

fn str_field<'a>(case: &'a Value, key: &str) -> &'a str {
    let value = field(case, key);
    assert!(value.is_string(), "`{key}` is not a string: {case}");
    value.as_str().unwrap_or_default()
}

#[test]
fn adf_to_text_matches_js_capture() {
    let fixture = cases(include_str!("fixtures/adf_to_text.json"));
    assert!(!fixture.is_empty());
    for case in &fixture {
        let got = adf_to_text(field(case, "node"));
        assert_eq!(
            got,
            str_field(case, "text"),
            "case {}",
            str_field(case, "name")
        );
    }
}

#[test]
fn text_to_adf_matches_js_capture() {
    let fixture = cases(include_str!("fixtures/text_to_adf.json"));
    assert!(!fixture.is_empty());
    for case in &fixture {
        let got = text_to_adf(str_field(case, "text"));
        assert_eq!(
            &got,
            field(case, "adf"),
            "text {:?}",
            str_field(case, "text")
        );
    }
}

fn parse_scopes(value: &Value) -> Option<Vec<JqlScope>> {
    value.as_array().map(|items| {
        items
            .iter()
            .map(|scope| JqlScope {
                project_id: str_field(scope, "projectId").to_owned(),
                include: scope
                    .get("include")
                    .and_then(Value::as_array)
                    .map(|labels| {
                        labels
                            .iter()
                            .map(|label| label.as_str().unwrap_or_default().to_owned())
                            .collect()
                    }),
                exclude: field(scope, "exclude")
                    .as_array()
                    .map(|labels| {
                        labels
                            .iter()
                            .map(|label| label.as_str().unwrap_or_default().to_owned())
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .collect()
    })
}

fn parse_labels(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|items| {
        items
            .iter()
            .map(|label| label.as_str().unwrap_or_default().to_owned())
            .collect()
    })
}

#[test]
fn intake_jql_matches_js_capture() {
    let fixture = cases(include_str!("fixtures/jql.json"));
    assert!(!fixture.is_empty());
    for case in &fixture {
        let scopes = parse_scopes(field(case, "scopes"));
        let labels = parse_labels(field(case, "labels"));
        let got = build_intake_jql(scopes.as_deref(), labels.as_deref());
        let expected = field(case, "jql").as_str().map(str::to_owned);
        assert_eq!(got, expected, "case {}", str_field(case, "name"));
    }
}
