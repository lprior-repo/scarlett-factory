#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/model_catalog_collation.json`, captured from the original JS: the
//! `String.prototype.localeCompare` results (Node ICU, default locale) and the
//! `buildModelCatalog` comparator from `routes/config.js`. Capture method: rust/MAP.md.

use std::cmp::Ordering;

use mastra_agent::locale_order::{catalog_order, collator, js_locale_compare};
use serde::Deserialize;

const FIXTURE: &str = include_str!("fixtures/model_catalog_collation.json");

#[derive(Deserialize)]
struct Fixture {
    strings: Vec<String>,
    matrix: Vec<Vec<i8>>,
    #[serde(rename = "entryCases")]
    entry_cases: Vec<EntryCase>,
    list: ListCase,
}

#[derive(Deserialize)]
struct Entry {
    provider: String,
    id: String,
}

#[derive(Deserialize)]
struct EntryCase {
    a: Entry,
    b: Entry,
    sign: i8,
}

#[derive(Deserialize)]
struct ListCase {
    input: Vec<Entry>,
    sorted: Vec<Entry>,
}

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).unwrap()
}

fn sign(ordering: Ordering) -> i8 {
    ordering as i8
}

#[test]
fn locale_compare_matrix_matches_js() {
    let fixture = fixture();
    for (i, row) in fixture.matrix.iter().enumerate() {
        for (j, expected) in row.iter().enumerate() {
            let actual = js_locale_compare(&fixture.strings[i], &fixture.strings[j]).unwrap();
            assert_eq!(
                sign(actual),
                *expected,
                "{:?} vs {:?}",
                fixture.strings[i],
                fixture.strings[j]
            );
        }
    }
}

#[test]
fn catalog_entry_order_matches_js() {
    let collation = collator().unwrap();
    for case in fixture().entry_cases {
        let actual = catalog_order(
            collation,
            &case.a.provider,
            &case.a.id,
            &case.b.provider,
            &case.b.id,
        );
        assert_eq!(sign(actual), case.sign, "{} vs {}", case.a.id, case.b.id);
    }
}

#[test]
fn catalog_sort_matches_js() {
    let collation = collator().unwrap();
    let case = fixture().list;
    let mut actual = case.input;
    actual.sort_by(|a, b| catalog_order(collation, &a.provider, &a.id, &b.provider, &b.id));
    let actual: Vec<(&str, &str)> = actual
        .iter()
        .map(|e| (e.provider.as_str(), e.id.as_str()))
        .collect();
    let expected: Vec<(&str, &str)> = case
        .sorted
        .iter()
        .map(|e| (e.provider.as_str(), e.id.as_str()))
        .collect();
    assert_eq!(actual, expected);
}
