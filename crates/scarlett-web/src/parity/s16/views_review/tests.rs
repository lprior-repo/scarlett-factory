use super::*;
use super::queue::review_resource_key;
use crate::parity::s16::models::{ExperimentResult, Score, TagProposal};

fn result(id: &str, status: &str, tags: &[&str]) -> ExperimentResult {
    ExperimentResult {
        id: id.to_owned(),
        item_id: format!("item-{id}"),
        experiment_id: "run-a".to_owned(),
        status: Some(status.to_owned()),
        tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
        ..ExperimentResult::default()
    }
}

fn item(id: &str, status: &str, tags: &[&str]) -> ReviewItem {
    ReviewItem {
        result: result(id, status, tags),
        dataset_id: "alpha".to_owned(),
        scores: BTreeMap::new(),
    }
}

#[test]
fn analysis_item_count_uses_singular_and_plural() {
    assert_eq!(analysis_item_count_label(1), "1 item will be analyzed");
    assert_eq!(analysis_item_count_label(0), "0 items will be analyzed");
    assert_eq!(analysis_item_count_label(3), "3 items will be analyzed");
}

#[test]
fn tag_filter_supports_all_untagged_and_named_tags() {
    let tagged = item("r1", REVIEW_STATUS, &["hallucitation"]);
    let untagged = item("r2", REVIEW_STATUS, &[]);
    let tags = result_tags(&tagged.result);
    assert!(matches_tag(&tags, ""));
    assert!(matches_tag(&tags, "hallucitation"));
    assert!(!matches_tag(&tags, UNTAGGED));
    assert!(!matches_tag(&tags, "other"));
    assert!(matches_tag(&result_tags(&untagged.result), UNTAGGED));
    assert!(!matches_tag(
        &result_tags(&untagged.result),
        "hallucitation"
    ));
}

#[test]
fn tag_options_are_most_used_first_with_alphabetical_ties() {
    let items = vec![
        item("r1", REVIEW_STATUS, &["beta", "alpha"]),
        item("r2", REVIEW_STATUS, &["beta"]),
        item("r3", REVIEW_STATUS, &["alpha"]),
    ];
    assert_eq!(tag_options(&items), ["beta", "alpha"]);
}

#[test]
fn completed_status_is_only_complete() {
    let mut context = ScreenContext::default();
    assert_eq!(review_status(&context), REVIEW_STATUS);
    context
        .query
        .insert("status".to_owned(), vec!["complete".to_owned()]);
    assert_eq!(review_status(&context), COMPLETE_STATUS);
    context
        .query
        .insert("status".to_owned(), vec!["needs-review".to_owned()]);
    assert_eq!(review_status(&context), REVIEW_STATUS);
}

#[test]
fn narrowing_the_scope_drops_experiment_and_review() {
    let mut context = ScreenContext::default();
    context
        .query
        .insert("targetType".to_owned(), vec!["agent".to_owned()]);
    context
        .query
        .insert("targetId".to_owned(), vec!["a1".to_owned()]);
    context
        .query
        .insert("experiment".to_owned(), vec!["run-a".to_owned()]);
    context
        .query
        .insert("review".to_owned(), vec!["r1".to_owned()]);
    let query = scope_query(&context, &[("targetType", Some("workflow".to_owned()))]);
    let pairs = super::super::url::query_pairs(&query);
    assert_eq!(pairs["targetType"], ["workflow"]);
    assert!(!pairs.contains_key("targetId"));
    assert!(!pairs.contains_key("experiment"));
    assert!(!pairs.contains_key("review"));
}

#[test]
fn changing_only_the_review_param_keeps_the_scope() {
    let mut context = ScreenContext::default();
    context
        .query
        .insert("experiment".to_owned(), vec!["run-a".to_owned()]);
    let query = scope_query(&context, &[("status", Some("complete".to_owned()))]);
    let pairs = super::super::url::query_pairs(&query);
    assert_eq!(pairs["experiment"], ["run-a"]);
    assert_eq!(pairs["status"], ["complete"]);
    assert!(!pairs.contains_key("review"));
}

#[test]
fn scores_group_by_item_and_scorer() {
    let scores = vec![
        Score {
            entity_id: Some("i1".to_owned()),
            scorer_id: Some("accuracy".to_owned()),
            score: Some(0.5),
            ..Score::default()
        },
        Score {
            entity_id: Some("i1".to_owned()),
            scorer_id: Some("accuracy".to_owned()),
            score: Some(0.75),
            ..Score::default()
        },
        Score {
            entity_id: Some("i2".to_owned()),
            scorer_id: Some("safety".to_owned()),
            score: None,
            ..Score::default()
        },
        Score {
            entity_id: None,
            dataset_item_id: Some("i3".to_owned()),
            scorer_id: Some("safety".to_owned()),
            score: Some(1.0),
            ..Score::default()
        },
    ];
    let grouped = scores_by_item(scores);
    assert_eq!(grouped["i1"]["accuracy"], 0.75);
    assert!(!grouped.contains_key("i2"));
    assert_eq!(grouped["i3"]["safety"], 1.0);
}

#[test]
fn proposals_start_accepted_and_merge_without_duplicates() {
    let page = ProposalPage {
        proposed_tags: vec![TagProposal {
            item_id: "r1".to_owned(),
            tags: vec!["a".to_owned(), "b".to_owned()],
            reason: Some("because".to_owned()),
        }],
    };
    let proposals = proposal_from_page(page);
    assert_eq!(proposals.len(), 1);
    assert!(proposals[0].accepted);
    assert_eq!(
        merge_tags(&["a".to_owned()], &proposals[0].tags),
        ["a", "b"]
    );
}

#[test]
fn input_preview_is_capped_at_one_hundred_chars() {
    let long = Value::String("x".repeat(150));
    assert_eq!(input_preview(&long).chars().count(), 100);
    assert_eq!(input_preview(&json!({"a":1})), "{\"a\":1}");
}

#[test]
fn pagination_continues_after_an_empty_page_and_stops_without_more() {
    let mut pagination = Pagination {
        has_more: true,
        ..Pagination::default()
    };
    assert_eq!(next_page(&pagination, 0).unwrap(), Some(1));
    assert_eq!(next_page(&pagination, 1).unwrap(), Some(2));
    pagination.has_more = false;
    assert_eq!(next_page(&pagination, 2).unwrap(), None);
    assert!(
        next_page(
            &Pagination {
                has_more: true,
                ..Pagination::default()
            },
            -1
        )
        .is_err()
    );
}

#[test]
fn traversal_budget_rejects_unbounded_loading() {
    let mut budget = TraversalBudget { remaining: 1 };
    assert!(budget.take("results").is_ok());
    assert!(budget.take("scores").is_err());
}

#[test]
fn result_patches_omit_unchanged_fields_and_empty_tag_lists_are_retained() {
    assert_eq!(
        ResultPatch::status(COMPLETE_STATUS).json(),
        json!({"status":"complete"})
    );
    assert_eq!(ResultPatch::tags(Vec::new()).json(), json!({"tags":[]}));
    assert_eq!(ResultPatch::default().json(), json!({}));
}

#[test]
fn clear_status_patch_sends_explicit_null() {
    assert_eq!(ResultPatch::clear_status().json(), json!({"status":null}));
}

#[test]
fn analyze_request_omits_absent_optional_fields() {
    let mut reviewed = item("r1", REVIEW_STATUS, &["existing"]);
    reviewed.result.input = json!("question");
    reviewed.result.output = Value::Null;
    reviewed.result.error = Value::Null;
    let without_optional = AnalyzeRequest {
        model_id: "provider/model".to_owned(),
        prompt: String::new(),
        items: vec![reviewed.clone()],
        available_tags: Vec::new(),
    };
    let body = analyze_body(&without_optional);
    assert_eq!(body["modelId"], "provider/model");
    assert_eq!(body["items"][0]["existingTags"], json!(["existing"]));
    assert!(body["items"][0].get("output").is_none());
    assert!(body["items"][0].get("error").is_none());
    assert!(body.get("prompt").is_none());
    assert!(body.get("availableTags").is_none());
    reviewed.result.output = json!("answer");
    let with_optional = AnalyzeRequest {
        prompt: "focus".to_owned(),
        available_tags: vec!["safety".to_owned()],
        items: vec![reviewed],
        ..without_optional
    };
    let body = analyze_body(&with_optional);
    assert_eq!(body["items"][0]["output"], "answer");
    assert_eq!(body["prompt"], "focus");
    assert_eq!(body["availableTags"], json!(["safety"]));
}

#[test]
fn proposal_requests_include_only_accepted_changes() {
    let items = vec![item("r1", REVIEW_STATUS, &["existing"])];
    let proposals = vec![
        Proposal {
            item_id: "r1".to_owned(),
            tags: vec!["existing".to_owned()],
            reason: None,
            accepted: true,
        },
        Proposal {
            item_id: "r1".to_owned(),
            tags: vec!["new".to_owned()],
            reason: None,
            accepted: false,
        },
    ];
    assert!(proposal_requests(&proposals, &items).is_empty());
    let proposals = vec![Proposal {
        item_id: "r1".to_owned(),
        tags: vec!["new".to_owned()],
        reason: None,
        accepted: true,
    }];
    let requests = proposal_requests(&proposals, &items);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].patch.json(), json!({"tags":["existing","new"]}));
}

#[test]
fn query_navigation_changes_the_resource_key() {
    let mut context = ScreenContext {
        project_id: "project".to_owned(),
        ..ScreenContext::default()
    };
    context
        .query
        .insert("status".to_owned(), vec!["needs-review".to_owned()]);
    let initial = review_resource_key(&context);
    context
        .query
        .insert("review".to_owned(), vec!["r1".to_owned()]);
    assert_ne!(review_resource_key(&context), initial);
    let detail = review_resource_key(&context);
    context
        .query
        .insert("status".to_owned(), vec!["complete".to_owned()]);
    assert_ne!(review_resource_key(&context), detail);
}

#[test]
fn visible_items_apply_the_tag_filter() {
    let data = QueueData {
        experiments: vec![],
        items: vec![
            item("r1", REVIEW_STATUS, &["hallucitation"]),
            item("r2", REVIEW_STATUS, &[]),
        ],
    };
    assert_eq!(visible_items(&data, "").len(), 2);
    assert_eq!(visible_items(&data, UNTAGGED).len(), 1);
    assert_eq!(visible_items(&data, "hallucitation")[0].result.id, "r1");
    assert!(visible_items(&data, "missing").is_empty());
}
