//! Replays `fixtures/binding_scope.json` (captured from the original
//! `scopeJiraSourcesToProject`) against the shared oracle in `common`.

mod common;

use common::{Oracle, epoch_ms, items, opt_strings, strings, text};
use factory_jira::binding_scope::{SourceBinding, scope_jira_sources_to_project};
use serde_json::Value;

#[test]
fn every_captured_case_matches_the_original() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/binding_scope.json")).unwrap_or_default();
    assert_eq!(cases.len(), 6, "fixture case count");
    for case in &cases {
        let name = text(&case["name"]);
        let input = &case["input"];
        let bindings: Vec<SourceBinding> = items(&input["bindings"])
            .iter()
            .map(|b| SourceBinding {
                source_id: text(&b["sourceId"]),
                factory_project_id: text(&b["factoryProjectId"]),
                labels: opt_strings(&b["labels"]),
                created_at_ms: epoch_ms(&text(&b["createdAt"])),
            })
            .collect();
        let factory = text(&input["factoryProjectId"]);
        let selected = strings(&input["selectedIds"]);

        let scope = scope_jira_sources_to_project(&Oracle, &bindings, &factory, &selected);

        assert_eq!(
            scope.source_ids,
            strings(&case["sourceIds"]),
            "{name}: sourceIds"
        );
        let expected_scopes = items(&case["scopes"]);
        assert_eq!(
            scope.scopes.len(),
            expected_scopes.len(),
            "{name}: scope count"
        );
        for (got, want) in scope.scopes.iter().zip(expected_scopes) {
            assert_eq!(
                got.project_id,
                text(&want["projectId"]),
                "{name}: projectId"
            );
            assert_eq!(
                got.slice.include,
                opt_strings(&want["include"]),
                "{name}: include"
            );
            assert_eq!(
                got.slice.exclude,
                strings(&want["exclude"]),
                "{name}: exclude"
            );
        }
        let queries = items(&case["takes"]);
        assert!(!queries.is_empty(), "{name}: takes queries present");
        for query in queries {
            let source = text(&query["sourceId"]);
            let labels = strings(&query["labels"]);
            let want = query["takes"].as_bool().unwrap_or_default();
            assert_eq!(
                scope.takes(&source, &labels),
                want,
                "{name}: takes({source}, {labels:?})"
            );
        }
    }
}
