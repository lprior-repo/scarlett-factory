use crate::exclusions::Exclusions;
use crate::extract::Extraction;
use crate::manifest::Manifest;
use crate::results::{Outcome, RunResults};
use crate::row::{Row, Status};
use crate::source::SOURCES;
use crate::tests_index::TestInventory;
use crate::text::{before, count_in};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub kind: &'static str,
    pub id: String,
    pub detail: String,
}

pub struct CheckInput<'a> {
    pub rows: &'a [Row],
    pub manifest: &'a Manifest,
    pub live: &'a Extraction,
    pub design_sha256: &'a str,
    pub inventory: &'a TestInventory,
    pub results: &'a RunResults,
    pub exclusions: &'a Exclusions,
}

pub fn violation(kind: &'static str, id: &str, detail: impl Into<String>) -> Violation {
    Violation {
        kind,
        id: id.to_string(),
        detail: detail.into(),
    }
}

pub fn check(input: &CheckInput) -> Vec<Violation> {
    let mut found = Vec::new();
    duplicate_ids(input.rows, &mut found);
    manifest_counts(input, &mut found);
    live_sources(input, &mut found);
    found.extend(registry_sources(input.live));
    unknown_exclusions(input, &mut found);
    for row in input.rows {
        row_rules(row, input, &mut found);
    }
    found
}

pub fn check_run(results: &RunResults, head: &str, clean: bool) -> Vec<Violation> {
    let mut found = Vec::new();
    for (path, commit) in results.commits() {
        if commit != head {
            found.push(violation(
                "stale-results",
                &path.display().to_string(),
                format!("recorded at {commit}, repository is at {head}"),
            ));
        }
    }
    if !clean {
        found.push(violation(
            "dirty-checkout",
            "repository",
            "uncommitted files are not covered by the recorded run",
        ));
    }
    found
}

fn unknown_exclusions(input: &CheckInput, found: &mut Vec<Violation>) {
    let ledger: HashSet<&str> = input.rows.iter().map(|row| row.id.as_str()).collect();
    for id in input.exclusions.row_ids().filter(|id| !ledger.contains(id)) {
        found.push(violation(
            "unknown-exclusion",
            id,
            "excluded row is not in the ledger",
        ));
    }
}

fn duplicate_ids(rows: &[Row], found: &mut Vec<Violation>) {
    let mut seen = HashSet::new();
    for row in rows {
        if !seen.insert(row.id.as_str()) {
            found.push(violation(
                "duplicate-id",
                &row.id,
                "id appears more than once",
            ));
        }
    }
}

fn manifest_counts(input: &CheckInput, found: &mut Vec<Violation>) {
    if input.manifest.design_sha256 != input.design_sha256 {
        found.push(violation(
            "design-checksum",
            "design",
            format!(
                "manifest {} but document is {}",
                input.manifest.design_sha256, input.design_sha256
            ),
        ));
    }
    if input.manifest.catalog_sha256 != input.live.catalog_sha256 {
        found.push(violation("catalog-checksum", "catalog", "requirement catalog digest changed"));
    }
    let mut actual: BTreeMap<_, usize> = BTreeMap::new();
    for row in input.rows {
        *actual.entry(row.source).or_default() += 1;
    }
    for source in SOURCES {
        let have = count_in(&actual, &source);
        let want = count_in(&input.manifest.counts, &source);
        if have != want {
            found.push(violation(
                "count-mismatch",
                source.name(),
                format!("ledger has {have} rows, manifest expects {want}"),
            ));
        }
    }
}

fn live_sources(input: &CheckInput, found: &mut Vec<Violation>) {
    let ledger: HashSet<&str> = input.rows.iter().map(|row| row.id.as_str()).collect();
    for set in &input.live.rows {
        let expected = count_in(&input.manifest.counts, &set.source);
        if set.rows.len() != expected {
            found.push(violation(
                "count-mismatch",
                set.source.name(),
                format!(
                    "source has {} rows, manifest expects {expected}",
                    set.rows.len()
                ),
            ));
        }
        let declared: HashSet<String> = set
            .rows
            .iter()
            .map(|row| format!("{}:{}", set.source.name(), row.key))
            .collect();
        for id in declared.iter().filter(|id| !ledger.contains(id.as_str())) {
            found.push(violation(
                "missing-row",
                id,
                "declared requirement has no ledger row",
            ));
        }
        for row in input
            .rows
            .iter()
            .filter(|row| row.source == set.source && !declared.contains(&row.id))
        {
            found.push(violation(
                "removed-source",
                &row.id,
                "ledger row has no declared requirement",
            ));
        }
    }
}

pub fn registry_sources(sources: &Extraction) -> Vec<Violation> {
    let mut found = Vec::new();
    for set in &sources.witnesses {
        let declared: HashSet<&str> = sources.rows.iter()
            .filter(|rows| rows.source == set.source)
            .flat_map(|rows| rows.rows.iter().map(|row| row.key.as_str()))
            .collect();
        for row in set.rows.iter().filter(|row| !declared.contains(row.key.as_str())) {
            let id = format!("{}:{}", set.source.name(), row.key);
            found.push(violation("undeclared-operation", &id, "registered operation has no requirement"));
        }
    }
    found
}

fn row_rules(row: &Row, input: &CheckInput, found: &mut Vec<Violation>) {
    match row.status {
        Status::Pending => found.push(violation("pending", &row.id, "not yet covered")),
        Status::ProposedExclusion => found.push(violation(
            "unapproved-exclusion",
            &row.id,
            "exclusion is only proposed",
        )),
        Status::Defect => found.push(violation("defect", &row.id, row.notes.to_string())),
        Status::ApprovedExclusion if row.notes.is_empty() => found.push(violation(
            "exclusion-without-reason",
            &row.id,
            "approved exclusion needs notes",
        )),
        Status::ApprovedExclusion
            if input.exclusions.user_ruling(&row.id) != Some(before(&row.notes, " ")) =>
        {
            found.push(violation(
                "unapproved-exclusion",
                &row.id,
                "notes must begin with the user ruling that excludes this row",
            ));
        }
        Status::ApprovedExclusion => {}
        Status::Covered => covered_rules(row, input, found),
    }
}

fn covered_rules(row: &Row, input: &CheckInput, found: &mut Vec<Violation>) {
    if row.tests.is_empty() {
        found.push(violation(
            "covered-without-test",
            &row.id,
            "covered row lists no test",
        ));
    }
    for test in &row.tests {
        let kind = match input.results.outcome(test) {
            Some(Outcome::Passed) => continue,
            Some(Outcome::Failed) => "failed-test",
            Some(Outcome::Ignored) => "ignored-test",
            None if input.inventory.contains(test) => "test-not-run",
            None => "unknown-test",
        };
        found.push(violation(kind, &row.id, test.to_string()));
    }
}

#[cfg(test)]
mod tests;
