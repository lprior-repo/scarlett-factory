//! Checks `id_collator` against `rust/parity/collation-vectors.jsonl`, which records Node 24's
//! `a.localeCompare(b)` (ICU 78.2, CLDR 48) for every ordered pair of a fixed id set.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;

use mastra_settings::plugin_registry::id_collator;
use serde_json::Value;

#[test]
fn collator_matches_node_locale_compare_for_every_recorded_pair() -> Result<(), String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../parity/collation-vectors.jsonl");
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let collator = id_collator().map_err(|err| err.to_string())?;
    let mut mismatches = Vec::new();
    let mut pairs = 0usize;
    for line in text.lines().filter(|line| !line.is_empty()) {
        let row: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        let a = row["a"].as_str().unwrap_or_default();
        let b = row["b"].as_str().unwrap_or_default();
        let expected = row["cmp"].as_i64().unwrap_or_default();
        let actual = match collator.compare(a, b) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        };
        pairs += 1;
        if actual != expected {
            mismatches.push(format!("{a:?} vs {b:?}: node {expected}, native {actual}"));
        }
    }
    assert!(pairs > 0, "no recorded pairs");
    assert!(
        mismatches.is_empty(),
        "{} mismatches: {mismatches:?}",
        mismatches.len()
    );
    Ok(())
}
