use super::*;

fn draft() -> ExperimentDraft {
    ExperimentDraft {
        name: "run".to_owned(),
        description: String::new(),
        target_type: "agent".to_owned(),
        target_id: "agent-1".to_owned(),
        version: None,
        request_context: None,
        agent_version: String::new(),
        scorer_ids: Vec::new(),
    }
}

#[test]
fn new_experiment_omits_unset_optional_fields() {
    let body = draft().body();
    let object = body.as_object().unwrap();
    assert!(!object.contains_key("description"));
    assert!(!object.contains_key("version"));
    assert!(!object.contains_key("requestContext"));
    assert!(!object.contains_key("agentVersion"));
    assert!(!object.contains_key("scorerIds"));
}

#[test]
fn result_patch_omits_all_unchanged_fields() {
    let result = ExperimentResult {
        status: Some("reviewed".to_owned()),
        tags: Some(vec!["one".to_owned()]),
        comment: Some("note".to_owned()),
        ..ExperimentResult::default()
    };
    let body = result_patch(&result, "reviewed", &["one".to_owned()], "note");
    assert_eq!(body, json!({}));
}

#[test]
fn result_patch_sends_only_changed_fields() {
    let result = ExperimentResult {
        status: Some("reviewed".to_owned()),
        tags: Some(vec!["one".to_owned()]),
        comment: Some("note".to_owned()),
        ..ExperimentResult::default()
    };
    let body = result_patch(&result, "complete", &["one".to_owned()], "note");
    assert_eq!(body, json!({"status":"complete"}));
}

#[test]
fn result_patch_against_the_shown_baseline_does_not_clobber_a_newer_value() {
    let shown = ExperimentResult {
        status: Some("reviewed".to_owned()),
        tags: Some(vec!["one".to_owned()]),
        comment: Some("note".to_owned()),
        ..ExperimentResult::default()
    };
    let body = result_patch(&shown, "reviewed", &["two".to_owned()], "note");
    assert_eq!(
        body,
        json!({"tags":["two"]}),
        "only the field the user edited is sent; a concurrent refresh of status is untouched"
    );
}

#[test]
fn result_patch_clears_status_comment_and_tags() {
    let result = ExperimentResult {
        status: Some("reviewed".to_owned()),
        tags: Some(vec!["one".to_owned()]),
        comment: Some("note".to_owned()),
        ..ExperimentResult::default()
    };
    let body = result_patch(&result, "", &[], "");
    assert_eq!(body, json!({"status":null,"tags":[],"comment":null}));
}

#[test]
fn experiment_patch_omits_unchanged_values_and_preserves_clear() {
    let unchanged = experiment_patch("run", Some("run"), "note", Some("note"));
    assert_eq!(unchanged, json!({}));
    let cleared = experiment_patch("run", Some("run"), "", Some("note"));
    assert_eq!(cleared, json!({"description":null}));
}

#[test]
fn metric_visibility_can_be_changed_without_losing_other_metrics() {
    let mut hidden = BTreeSet::from(["errors".to_owned()]);
    toggle_metric(&mut hidden, "average", false);
    assert!(!metric_visible(&hidden, "average"));
    assert!(!metric_visible(&hidden, "errors"));
    toggle_metric(&mut hidden, "average", true);
    assert!(metric_visible(&hidden, "average"));
    assert!(!metric_visible(&hidden, "errors"));
}
