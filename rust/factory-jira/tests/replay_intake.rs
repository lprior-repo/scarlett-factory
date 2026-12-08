//! Replays `fixtures/intake.json` (captured from the installed
//! `integrations/platform/jira/intake.js`) against the pure intake helpers.

use factory_jira::intake::{
    IssueRef, PageCursor, SourceId, StateType, TransitionTarget, current_status_matches,
    decode_issue_reference, decode_source_id, encode_issue_reference, encode_page_cursor,
    encode_source_id, group_sources, listed_issue, normalize_site_url, poll_item,
    resolve_intake_dispatch, resolve_transition,
};
use factory_jira::jql::{JqlScope, build_intake_jql};
use serde_json::{Value, json};

fn fixture_case(name: &str) -> Value {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/intake.json")).unwrap_or_default();
    cases
        .into_iter()
        .find(|c| c["name"] == name)
        .unwrap_or_default()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

const SOURCE: &str = "jira-project:eyJjb25uZWN0aW9uSWQiOiJjb25uLWEiLCJwcm9qZWN0SWQiOiIxMDAwMCJ9";
const ISSUE_REF_NO_PROJECT: &str =
    "jira-issue:eyJjb25uZWN0aW9uSWQiOiJjb25uLWEiLCJpc3N1ZUlkIjoiRU5HLTEifQ";
const ISSUE_REF_WITH_PROJECT: &str = "jira-issue:eyJjb25uZWN0aW9uSWQiOiJjb25uLWEiLCJpc3N1ZUlkIjoiMTAwMDEiLCJwcm9qZWN0SWQiOiIxMDAwMCJ9";
const ISSUE_REF_PROJECT_P: &str =
    "jira-issue:eyJjb25uZWN0aW9uSWQiOiJjb25uLWEiLCJpc3N1ZUlkIjoiRU5HLTEiLCJwcm9qZWN0SWQiOiJwIn0";

#[test]
fn codecs_match_js_capture() {
    let expected = fixture_case("codec_source_and_reference")["outcome"]["value"].clone();
    assert_eq!(text(&expected["source"]), SOURCE);
    assert_eq!(encode_source_id("conn-a", "10000"), SOURCE);
    assert_eq!(
        decode_source_id(SOURCE),
        Some(SourceId {
            connection_id: "conn-a".to_owned(),
            project_id: "10000".to_owned(),
        })
    );
    // Refusal: no prefix, or a non-JSON payload, does not decode.
    assert_eq!(decode_source_id("eyJjb25uZWN0aW9uSWQiOiJjb25uLWEifQ"), None);
    assert_eq!(decode_source_id("jira-project:bm90IGpzb24"), None);

    let no_project = IssueRef {
        connection_id: "conn-a".to_owned(),
        issue_id: "ENG-1".to_owned(),
        project_id: None,
    };
    assert_eq!(
        encode_issue_reference(&no_project),
        text(&expected["issueRef"])
    );
    assert_eq!(
        decode_issue_reference(ISSUE_REF_NO_PROJECT),
        Some(no_project)
    );

    let with_project = IssueRef {
        connection_id: "conn-a".to_owned(),
        issue_id: "10001".to_owned(),
        project_id: Some("10000".to_owned()),
    };
    assert_eq!(
        encode_issue_reference(&with_project),
        text(&expected["issueRefWithProject"])
    );
    assert_eq!(
        decode_issue_reference(ISSUE_REF_WITH_PROJECT),
        Some(with_project)
    );
    assert_eq!(
        decode_issue_reference(ISSUE_REF_PROJECT_P),
        Some(IssueRef {
            connection_id: "conn-a".to_owned(),
            issue_id: "ENG-1".to_owned(),
            project_id: Some("p".to_owned()),
        })
    );
}

#[test]
fn dispatch_resolves_issue_references_only() {
    let external_id = text(
        &fixture_case("list_items_maps_poll_rows")["outcome"]["value"]["items"][0]["source"]["externalId"],
    );

    let dispatch = resolve_intake_dispatch("issue", &external_id);
    assert!(
        dispatch.is_some(),
        "issue reference with a project dispatches"
    );
    let Some(dispatch) = dispatch else { return };
    assert_eq!(
        dispatch.connection,
        json!({ "type": "oauth", "accessToken": "jira-connection:conn-a" })
    );
    assert_eq!(dispatch.source_id.as_deref(), Some(SOURCE));
    assert_eq!(dispatch.issue_id, "ENG-1");

    // Refusal: only `issue` sources dispatch, and an undecodable reference does not.
    assert!(resolve_intake_dispatch("project", &external_id).is_none());
    assert!(resolve_intake_dispatch("issue", "not-a-reference").is_none());
}

#[test]
fn poll_rows_match_js_capture() {
    let case = fixture_case("list_items_maps_poll_rows");
    let issue = &case["trace"][0]["response"]["body"]["issues"][0];
    let site = normalize_site_url("https://acme.atlassian.net").ok();
    assert!(site.is_some(), "site url must normalize");
    let Some(site) = site else { return };

    let row = poll_item(&listed_issue(issue, "conn-a", None, &site));

    assert_eq!(row, case["outcome"]["value"]["items"][0]);
}

#[test]
fn transitions_resolve_the_completed_state() {
    let case = fixture_case("update_completed_transitions_then_refetch");
    let issue = &case["trace"][0]["response"]["body"];
    let transitions = case["trace"][1]["response"]["body"]["transitions"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    assert!(!current_status_matches(
        issue,
        &TransitionTarget::ByStateType(StateType::Completed)
    ));
    let completed = resolve_transition(
        &transitions,
        &TransitionTarget::ByStateType(StateType::Completed),
    );
    assert_eq!(completed.map(|t| text(&t["id"])), Some("31".to_owned()));

    // Canceled matches a done-category transition whose name contains "cancel".
    let canceled = resolve_transition(
        &transitions,
        &TransitionTarget::ByStateType(StateType::Canceled),
    );
    assert_eq!(canceled.map(|t| text(&t["id"])), Some("41".to_owned()));

    // Refusal: no transition reaches an unknown name.
    assert!(
        resolve_transition(
            &transitions,
            &TransitionTarget::ByName("Archived".to_owned())
        )
        .is_none()
    );
}

#[test]
fn group_sources_locale_order_matches_js_capture() {
    let case = fixture_case("list_active_locale_grouping_order");
    let pages = case["outcome"]["value"]["pages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !pages.is_empty(),
        "the capture must record at least one page"
    );

    // The scopes exactly as the real `listActiveIssues` receives them.
    let mut scopes = Vec::new();
    for scope in case["setup"]["scopes"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let labels = |key: &str| {
            scope[key]
                .as_array()
                .map(|values| values.iter().map(text).collect())
        };
        scopes.push(JqlScope {
            project_id: text(&scope["projectId"]),
            include: labels("include"),
            exclude: labels("exclude").unwrap_or_default(),
        });
    }

    let grouped = group_sources(&scopes);
    assert!(grouped.is_ok(), "collation data must be available");
    let Some(groups) = grouped.ok() else {
        return;
    };
    assert_eq!(groups.len(), pages.len(), "one group per captured page");

    for (index, page) in pages.iter().enumerate() {
        // The page order is the locale group order the real run served.
        assert_eq!(
            groups[index].connection_id,
            text(&page["connection_id"]),
            "group order is locale order"
        );

        // The real run's JQL for the group is exactly the port's JQL over the
        // grouped scopes: this pins scope order, dedup and first-scope-wins.
        assert_eq!(
            build_intake_jql(Some(&groups[index].scopes), None),
            Some(text(&page["jql"])),
            "the captured JQL pins the grouped scope order"
        );

        // An issue without `fields.project` falls back to the group's first
        // scope, so the captured fallback source id pins the first project.
        let fallback = decode_source_id(&text(&page["fallback_source_id"]));
        assert_eq!(
            fallback.as_ref().map(|source| source.project_id.as_str()),
            groups[index]
                .scopes
                .first()
                .map(|scope| scope.project_id.as_str()),
            "the fallback project is the group's first scope"
        );

        // The cursor chain resumes group k+1 until the last page.
        let next = &page["next_cursor"];
        if next.is_null() {
            assert_eq!(index + 1, groups.len(), "the last page ends the chain");
        } else {
            assert_eq!(
                encode_page_cursor(&PageCursor {
                    group: index as u64 + 1,
                    jira: None,
                }),
                text(next),
                "the cursor resumes the next group"
            );
        }
    }
}
