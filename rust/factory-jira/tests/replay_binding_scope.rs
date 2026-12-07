//! Replays `binding_scope.json` (captured from the original
//! `scopeJiraSourcesToProject`). The intake label rules are not ported; the
//! oracle below transcribes `bindingLabelSlice`/`bindingTakesIssue` from
//! `storage/domains/intake/base.js` (lines 170-200) and stands in for them.

use std::cmp::Ordering;

use factory_jira::binding_scope::{
    IntakeBindingRules, LabelSlice, SourceBinding, scope_jira_sources_to_project,
};
use serde_json::Value;

/// Oracle: `normalizeIntakeLabel` is `label.trim().toLowerCase()`.
fn normalize(label: &str) -> String {
    label.trim().to_lowercase()
}

/// Oracle: `inPrecedenceOrder` sorts by createdAt, then factoryProjectId.
fn precedes(left: &SourceBinding, right: &SourceBinding) -> bool {
    match left.created_at_ms.cmp(&right.created_at_ms) {
        Ordering::Equal => left.factory_project_id <= right.factory_project_id,
        other => other == Ordering::Less,
    }
}

struct Oracle;

impl IntakeBindingRules for Oracle {
    fn label_slice(&self, binding: &SourceBinding, siblings: &[SourceBinding]) -> LabelSlice {
        let labelled: Vec<&SourceBinding> = siblings
            .iter()
            .filter(|s| s.labels.is_some() && s.factory_project_id != binding.factory_project_id)
            .collect();
        match &binding.labels {
            None => LabelSlice {
                include: None,
                exclude: labelled
                    .iter()
                    .flat_map(|s| s.labels.clone().unwrap_or_default())
                    .collect(),
            },
            Some(include) => LabelSlice {
                include: Some(include.clone()),
                exclude: labelled
                    .iter()
                    .filter(|s| precedes(s, binding))
                    .flat_map(|s| s.labels.clone().unwrap_or_default())
                    .collect(),
            },
        }
    }

    fn takes_issue(
        &self,
        binding: &SourceBinding,
        siblings: &[SourceBinding],
        labels: &[String],
    ) -> bool {
        let carried: Vec<String> = labels.iter().map(|l| normalize(l)).collect();
        let slice = self.label_slice(binding, siblings);
        if slice
            .exclude
            .iter()
            .any(|l| carried.contains(&normalize(l)))
        {
            return false;
        }
        match &slice.include {
            None => true,
            Some(include) => include.iter().any(|l| carried.contains(&normalize(l))),
        }
    }
}

/// Days since 1970-01-01 (proleptic Gregorian), Howard Hinnant's algorithm.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses the fixed `YYYY-MM-DDTHH:MM:SS.sssZ` form into epoch milliseconds.
fn epoch_ms(iso: &str) -> i64 {
    let num = |range: std::ops::Range<usize>| -> i64 {
        iso.get(range)
            .and_then(|s| s.parse().ok())
            .unwrap_or_default()
    };
    let days = days_from_civil(num(0..4), num(5..7), num(8..10));
    let secs = days * 86_400 + num(11..13) * 3_600 + num(14..16) * 60 + num(17..19);
    secs * 1_000 + num(20..23)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| items.iter().map(text).collect())
        .unwrap_or_default()
}

fn opt_strings(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|_| strings(value))
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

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
