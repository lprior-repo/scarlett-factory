use crate::extract::SourceSet;
use crate::manifest::Manifest;
use crate::row::{Row, Status};
use crate::source::SOURCES;
use crate::text::count_in;
use crate::tests_index::{PassedTests, TestInventory};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub kind: &'static str,
    pub id: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActualPins {
    pub fabro: Option<String>,
    pub mastra: Option<String>,
}

pub struct CheckInput<'a> {
    pub rows: &'a [Row],
    pub manifest: &'a Manifest,
    pub live: &'a [SourceSet],
    pub reference_sha256: &'a str,
    pub inventory: &'a TestInventory,
    pub passed: Option<&'a PassedTests>,
}

fn violation(kind: &'static str, id: &str, detail: impl Into<String>) -> Violation {
    Violation { kind, id: id.to_string(), detail: detail.into() }
}

pub fn check(input: &CheckInput) -> Vec<Violation> {
    let mut found = Vec::new();
    duplicate_ids(input.rows, &mut found);
    manifest_counts(input, &mut found);
    live_sources(input, &mut found);
    for row in input.rows {
        row_rules(row, input, &mut found);
    }
    found
}

pub fn check_pins(manifest: &Manifest, pins: &ActualPins) -> Vec<Violation> {
    let mut found = Vec::new();
    let expected = [
        ("fabro", pins.fabro.as_deref(), manifest.fabro_pin.as_str()),
        ("mastra", pins.mastra.as_deref(), manifest.mastra_pin.as_str()),
    ];
    for (name, actual, pin) in expected {
        if let Some(actual) = actual
            && actual != pin
        {
            found.push(violation("source-pin", name, format!("checkout is at {actual}, manifest pins {pin}")));
        }
    }
    found
}

fn duplicate_ids(rows: &[Row], found: &mut Vec<Violation>) {
    let mut seen = HashSet::new();
    for row in rows {
        if !seen.insert(row.id.as_str()) {
            found.push(violation("duplicate-id", &row.id, "id appears more than once"));
        }
    }
}

fn manifest_counts(input: &CheckInput, found: &mut Vec<Violation>) {
    if input.manifest.reference_sha256 != input.reference_sha256 {
        found.push(violation("reference-checksum", "mastra-reference", format!("manifest {} but snapshot is {}", input.manifest.reference_sha256, input.reference_sha256)));
    }
    let mut actual: BTreeMap<_, usize> = BTreeMap::new();
    for row in input.rows {
        *actual.entry(row.source).or_default() += 1;
    }
    for source in SOURCES {
        let have = count_in(&actual, &source);
        let want = count_in(&input.manifest.counts, &source);
        if have != want {
            found.push(violation("count-mismatch", source.name(), format!("ledger has {have} rows, manifest expects {want}")));
        }
    }
}

fn live_sources(input: &CheckInput, found: &mut Vec<Violation>) {
    let ledger: HashSet<&str> = input.rows.iter().map(|row| row.id.as_str()).collect();
    for set in input.live {
        let expected = count_in(&input.manifest.counts, &set.source);
        if set.rows.len() != expected {
            found.push(violation("count-mismatch", set.source.name(), format!("source has {} rows, manifest expects {expected}", set.rows.len())));
        }
        let upstream: HashSet<String> = set.rows.iter().map(|row| format!("{}:{}", set.source.name(), row.key)).collect();
        for id in upstream.iter().filter(|id| !ledger.contains(id.as_str())) {
            found.push(violation("missing-row", id, "upstream row has no ledger row"));
        }
        for row in input.rows.iter().filter(|row| row.source == set.source && !upstream.contains(&row.id)) {
            found.push(violation("removed-upstream", &row.id, "ledger row has no upstream row"));
        }
    }
}

fn row_rules(row: &Row, input: &CheckInput, found: &mut Vec<Violation>) {
    match row.status {
        Status::Pending => found.push(violation("pending", &row.id, "not yet covered")),
        Status::ProposedExclusion => found.push(violation("unapproved-exclusion", &row.id, "exclusion is only proposed")),
        Status::Defect => found.push(violation("defect", &row.id, row.notes.to_string())),
        Status::ApprovedExclusion if row.notes.is_empty() => found.push(violation("exclusion-without-reason", &row.id, "approved exclusion needs notes")),
        Status::ApprovedExclusion => {}
        Status::Covered => covered_rules(row, input, found),
    }
}

fn covered_rules(row: &Row, input: &CheckInput, found: &mut Vec<Violation>) {
    if row.tests.is_empty() {
        found.push(violation("covered-without-test", &row.id, "covered row lists no test"));
    }
    for test in &row.tests {
        if !input.inventory.contains(test) {
            found.push(violation("missing-test", &row.id, test.to_string()));
        } else if input.passed.is_some_and(|passed| !passed.contains(test)) {
            found.push(violation("test-not-passed", &row.id, test.to_string()));
        }
    }
}

#[cfg(test)]
mod tests;
