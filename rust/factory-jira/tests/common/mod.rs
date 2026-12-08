//! Shared replay oracle: the original `scopeJiraSourcesToProject` label rules
//! and fixture value decoders. The intake label rules are not ported; this
//! transcribes `bindingLabelSlice`/`bindingTakesIssue` from
//! `storage/domains/intake/base.js` (lines 170-200) and stands in for them.

use std::cmp::Ordering;

use factory_jira::binding_scope::{IntakeBindingRules, LabelSlice, SourceBinding};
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

pub struct Oracle;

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
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses the fixed `YYYY-MM-DDTHH:MM:SS.sssZ` form into epoch milliseconds.
pub fn epoch_ms(iso: &str) -> i64 {
    let num = |range: std::ops::Range<usize>| -> i64 {
        iso.get(range)
            .and_then(|s| s.parse().ok())
            .unwrap_or_default()
    };
    let days = days_from_civil(num(0..4), num(5..7), num(8..10));
    let secs = days * 86_400 + num(11..13) * 3_600 + num(14..16) * 60 + num(17..19);
    secs * 1_000 + num(20..23)
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| items.iter().map(text).collect())
        .unwrap_or_default()
}

pub fn opt_strings(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|_| strings(value))
}

pub fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
