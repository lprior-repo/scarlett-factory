use super::*;

fn issue_at<'a>(issues: &'a [Issue], code: &str) -> &'a Issue {
    issues
        .iter()
        .find(|issue| issue.code == code)
        .unwrap_or_else(|| panic!("no {code} issue in {issues:?}"))
}

fn plan(pred: Value) -> (Option<Planned>, Vec<Issue>) {
    let mut issues = Vec::new();
    let mut path = vec!["where".into()];
    let mut nodes = 0u32;
    let planned = plan_predicate(&pred, &mut path, &mut issues, "trace", false, 1, &mut nodes);
    validate_predicate(&pred, &mut issues);
    (planned, issues)
}

fn eq(field: &str, literal: Value) -> Value {
    json!({"op": "eq", "left": {"path": field}, "right": {"literal": literal}})
}

#[test]
fn relation_plans_with_child_path_and_context_registry() {
    let (planned, issues) = plan(json!({
        "op": "and",
        "args": [eq("environment", json!("local")),
                   json!({"spans": {"some": {"op": "eq", "left": {"path": "name"}, "right": {"literal": "Chat"}}}})]
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Boolean { args, .. }) => match &args[1] {
            Planned::Relation {
                collection,
                quantifier,
                predicate,
            } => {
                assert_eq!(collection, "spans");
                assert_eq!(quantifier, "some");
                match predicate.as_ref() {
                    Planned::Comparison { field, value, .. } => {
                        assert_eq!(field, "name");
                        assert_eq!(value, &json!("Chat"));
                    }
                    other => panic!("child plan {other:?}"),
                }
            }
            other => panic!("relation plan {other:?}"),
        },
        other => panic!("boolean plan {other:?}"),
    }
}

#[test]
fn relation_child_span_id_is_rejected_at_the_child_path() {
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "exists", "path": "spanId"}}
    }));
    let issue = issue_at(&issues, "field_not_allowed");
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("path")
        ]
    );
}

#[test]
fn relation_child_unknown_field_uses_context_registry() {
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "eq", "left": {"path": "bogus"}, "right": {"literal": "x"}}}
    }));
    let issue = issue_at(&issues, "field_not_allowed");
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("left"),
            Value::from("path")
        ]
    );
}

#[test]
fn scores_relation_child_uses_scores_registry() {
    let (planned, issues) = plan(json!({
        "scores": {"some": {"op": "eq", "left": {"path": "scorerId"}, "right": {"literal": "s"}}}
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Relation { collection, .. }) => assert_eq!(collection, "scores"),
        other => panic!("relation plan {other:?}"),
    }
    let (_, issues) = plan(json!({
        "scores": {"some": {"op": "eq", "left": {"path": "environment"}, "right": {"literal": "x"}}}
    }));
    assert!(
        issue_at(&issues, "field_not_allowed")
            .path
            .contains(&json!("scores"))
    );
}

#[test]
fn nested_relation_is_rejected_at_the_nested_path() {
    let (_, issues) = plan(json!({
        "spans": {"some": {"scores": {"none": {"op": "exists", "path": "error"}}}}
    }));
    let issue = issue_at(&issues, "invalid_request");
    assert_eq!(issue.message, NESTED_RELATIONS);
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some")
        ]
    );
}

#[test]
fn related_clause_boundary_is_eight() {
    let many = json!({"op": "and", "args": (0..9)
        .map(|_| json!({"spans": {"some": {"op": "exists", "path": "error"}}}))
        .collect::<Vec<_>>()});
    let (_, issues) = plan(many);
    let issue = issue_at(&issues, "predicate_too_complex");
    assert_eq!(issue.message, RELATED_CLAUSES);
    assert_eq!(
        issue.path,
        vec![Value::from("where"), Value::from("args"), json!(8)]
    );
}

#[test]
fn node_limit_is_one_hundred() {
    let many = json!({"op": "and", "args": (0..100)
        .map(|_| eq("environment", json!("local")))
        .collect::<Vec<_>>()});
    let (_, issues) = plan(many);
    let issue = issue_at(&issues, "predicate_too_complex");
    assert_eq!(
        issue.path,
        vec![Value::from("where"), Value::from("args"), json!(99)]
    );
}

#[test]
fn literal_units_boundary_is_one_thousand() {
    let set = json!({"op":"in", "value":{"path":"environment"}, "set":vec!["local";100]});
    let mut args = vec![set; 10];
    let (_, issues) = plan(json!({"op":"and", "args":args}));
    assert!(issues.is_empty(), "{issues:?}");
    args.push(eq("environment", json!("local")));
    let (_, issues) = plan(json!({"op":"and", "args":args}));
    let issue = issue_at(&issues, "predicate_too_complex");
    assert_eq!(issue.message, LITERAL_UNITS);
    assert_eq!(
        issue.path,
        json!(["where", "args", 10, "right", "literal"])
            .as_array()
            .unwrap()
            .to_owned()
    );
}

#[test]
fn timestamp_literals_normalize_to_iso_millis() {
    let (planned, issues) = plan(json!({
        "spans": {"some": {"op": "gt", "left": {"path": "startedAt"}, "right": {"literal": "2024-01-01T00:00:00+01:00"}}}
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Relation { predicate, .. }) => match predicate.as_ref() {
            Planned::Comparison { value, .. } => {
                assert_eq!(value, &json!("2023-12-31T23:00:00.000Z"));
            }
            other => panic!("child plan {other:?}"),
        },
        other => panic!("relation plan {other:?}"),
    }
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "gt", "left": {"path": "startedAt"}, "right": {"literal": "not-a-date"}}}
    }));
    let issue = issue_at(&issues, "invalid_literal");
    assert_eq!(issue.message, LITERAL_TYPE);
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("right"),
            Value::from("literal")
        ]
    );
}

#[test]
fn ordered_number_literal_must_be_finite_number() {
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "lt", "left": {"path": "durationMs"}, "right": {"literal": "fast"}}}
    }));
    assert_eq!(issue_at(&issues, "invalid_literal").message, LITERAL_TYPE);
    let (_, issues) = plan(json!({
        "scores": {"some": {"op": "gte", "left": {"path": "score"}, "right": {"literal": 0.75}}}
    }));
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn string_or_number_membership_requires_type_homogeneity() {
    let (_, issues) = plan(json!({
        "feedback": {"some": {"op": "in", "value": {"path": "value"}, "set": ["a", 1]}}
    }));
    assert_eq!(issue_at(&issues, "invalid_literal").message, MEMBERSHIP_SET);
    let (planned, issues) = plan(json!({
        "feedback": {"some": {"op": "in", "value": {"path": "value"}, "set": ["a", "b"]}}
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Relation { predicate, .. }) => match predicate.as_ref() {
            Planned::Membership { values, .. } => assert_eq!(values.len(), 2),
            other => panic!("child plan {other:?}"),
        },
        other => panic!("relation plan {other:?}"),
    }
}

#[test]
fn membership_field_issue_paths_follow_the_membership_rule() {
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "in", "value": {"path": "bogus"}, "set": ["a"]}}
    }));
    let issue = issue_at(&issues, "field_not_allowed");
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("value"),
            Value::from("path")
        ]
    );
}

#[test]
fn matches_literal_requires_text_after_normalization() {
    let (planned, issues) = plan(json!({
        "spans": {"some": {"op": "matches", "left": {"path": "name"}, "right": {"literal": "  Héllo  "}}}
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Relation { predicate, .. }) => match predicate.as_ref() {
            Planned::Text { value, .. } => assert_eq!(value, &json!("héllo")),
            other => panic!("child plan {other:?}"),
        },
        other => panic!("relation plan {other:?}"),
    }
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "matches", "left": {"path": "name"}, "right": {"literal": "!!! ???"}}}
    }));
    let issue = issue_at(&issues, "invalid_literal");
    assert_eq!(issue.message, EMPTY_TEXT);
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("right"),
            Value::from("literal")
        ]
    );
}

#[test]
fn operator_mismatch_uses_the_dashboard_message() {
    let (_, issues) = plan(json!({
        "spans": {"some": {"op": "matches", "left": {"path": "status"}, "right": {"literal": "ok"}}}
    }));
    let issue = issue_at(&issues, "operator_not_allowed");
    assert_eq!(
        issue.message,
        "Operator matches is not supported for field status"
    );
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("spans"),
            Value::from("some"),
            Value::from("op")
        ]
    );
}

#[test]
fn root_token_predicate_reports_missing_host() {
    let (_, issues) = plan(json!({
        "op": "hasAllTokens", "left": {"path":"input"}, "right": {"literal":"search"}
    }));
    let issue = issue_at(&issues, "operator_not_allowed");
    assert_eq!(issue.message, TOKEN_HOST);
    assert_eq!(issue.path, vec![Value::from("where"), Value::from("op")]);
}

#[test]
fn metadata_keys_require_a_non_empty_top_level_key() {
    let (_, issues) = plan(json!({
        "op": "eq", "left": {"path": "metadata."}, "right": {"literal": "x"}
    }));
    assert_eq!(
        issue_at(&issues, "invalid_metadata_key").message,
        METADATA_KEY
    );
    let (_, issues) = plan(json!({
        "op": "eq", "left": {"path": "metadata.a.b"}, "right": {"literal": "x"}
    }));
    assert_eq!(
        issue_at(&issues, "invalid_metadata_key").message,
        METADATA_KEY
    );
    let (planned, issues) = plan(json!({
        "op": "eq", "left": {"path": "metadata.topic"}, "right": {"literal": "x"}
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Comparison { field, .. }) => assert_eq!(field, "metadata.topic"),
        other => panic!("plan {other:?}"),
    }
}

#[test]
fn template_path_normalization_strips_wrapper_and_trims() {
    assert_eq!(normalize_path("  ${name}  "), "name");
    assert_eq!(normalize_path(" ${ name }"), "name");
    assert_eq!(normalize_path(" plain "), "plain");
    let (planned, issues) = plan(json!({
        "op": "eq", "left": {"path": " ${environment} "}, "right": {"literal": "local"}
    }));
    assert!(issues.is_empty(), "{issues:?}");
    match planned {
        Some(Planned::Comparison { field, .. }) => assert_eq!(field, "environment"),
        other => panic!("plan {other:?}"),
    }
}

#[test]
fn comparison_without_operands_reports_the_dashboard_message() {
    let (_, issues) = plan(json!({
        "op": "eq", "left": {"literal": "a"}, "right": {"literal": "b"}
    }));
    let issue = issue_at(&issues, "invalid_operands");
    assert_eq!(issue.message, COMPARISON_OPERANDS);
    assert_eq!(issue.path, vec![Value::from("where")]);
}

#[test]
fn membership_without_field_path_reports_the_membership_message() {
    let (_, issues) = plan(json!({
        "op": "in", "value": {"literal": "a"}, "set": ["x"]
    }));
    let issue = issue_at(&issues, "invalid_operands");
    assert_eq!(issue.message, MEMBERSHIP_PATH);
    assert_eq!(issue.path, vec![Value::from("where"), Value::from("value")]);
}

#[test]
fn not_uses_the_arg_child_path() {
    let (_, issues) = plan(json!({
        "op": "not", "arg": {"op": "eq", "left": {"path": "bogus"}, "right": {"literal": "x"}}
    }));
    let issue = issue_at(&issues, "field_not_allowed");
    assert_eq!(
        issue.path,
        vec![
            Value::from("where"),
            Value::from("arg"),
            Value::from("left"),
            Value::from("path")
        ]
    );
}

#[test]
fn query_text_normalization_matches_the_dashboard_transform() {
    assert_eq!(normalize_query_text("  Héllo  World! "), "héllo world");
    assert_eq!(normalize_query_text("STRASSE"), "strasse");
    assert_eq!(normalize_query_text("ıstanbul"), "ıstanbul");
    assert_eq!(normalize_query_text("!!!"), "");
}

#[test]
fn eight_clauses_plan_clean_and_nine_cross_the_boundary() {
    let eight = json!({"op": "and", "args": (0..8)
        .map(|_| json!({"spans": {"some": {"op": "exists", "path": "error"}}}))
        .collect::<Vec<_>>()});
    let (planned, issues) = plan(eight);
    assert!(issues.is_empty(), "{issues:?}");
    assert!(planned.is_some());
    let nine = json!({"op": "and", "args": (0..9)
        .map(|_| json!({"spans": {"some": {"op": "exists", "path": "error"}}}))
        .collect::<Vec<_>>()});
    let (_, issues) = plan(nine);
    assert_eq!(
        issue_at(&issues, "predicate_too_complex").message,
        RELATED_CLAUSES
    );
}
