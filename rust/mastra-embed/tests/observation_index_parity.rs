//! Statement-level parity for the observation vector table's index statements
//! against the recorded `@mastra/pg` `createIndex` calls in
//! `parity/observation-index.json`.

use mastra_embed::observation_index::{create_statements, ivfflat_lists, metadata_index_statement};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NAME: &str = "memory_observations_384";
const VECTOR_TYPE: &str = "public.vector";
const DIMENSION: u32 = 384;
const RECORDED_FIELDS: [&str; 2] = ["resource_id", "thread_id"];

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/observation-index.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn recorded_create(record: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let call = record["calls"]
        .as_array()
        .ok_or("calls must be an array")?
        .iter()
        .find(|c| c["label"] == "create")
        .ok_or("create call missing")?;
    call["statements"]
        .as_array()
        .ok_or("statements must be an array")?
        .iter()
        .map(|s| {
            Ok(s["text"]
                .as_str()
                .ok_or("text must be a string")?
                .to_owned())
        })
        .collect()
}

#[test]
fn fixed_index_statements_match_recorded_create_call() -> TestResult {
    let record = oracle()?;
    let recorded = recorded_create(&record)?;
    let rendered = create_statements(NAME, VECTOR_TYPE, DIMENSION, 100);
    // Recorded positions: CREATE TABLE 3, ADD namespace 8, namespace index 10,
    // ivfflat 19 (the table was empty, so lists is the 100 floor).
    assert_eq!(rendered[0], recorded[3], "create table");
    assert_eq!(rendered[1], recorded[8], "add namespace column");
    assert_eq!(rendered[2], recorded[10], "namespace index");
    assert_eq!(rendered[3], recorded[19], "ivfflat index");
    Ok(())
}

#[test]
fn metadata_index_statements_match_recorded_create_call() -> TestResult {
    let record = oracle()?;
    let recorded = recorded_create(&record)?;
    for (offset, field) in RECORDED_FIELDS.iter().enumerate() {
        let got = metadata_index_statement(NAME, field)?;
        assert_eq!(got, recorded[20 + offset], "metadata index for {field}");
    }
    Ok(())
}

#[test]
fn ivfflat_lists_follow_the_original_formula() {
    assert_eq!(ivfflat_lists(0), 100, "empty table floors at 100");
    assert_eq!(ivfflat_lists(2_500), 100, "sqrt 50 * 2");
    assert_eq!(ivfflat_lists(10_000), 200, "sqrt 100 * 2");
    assert_eq!(
        ivfflat_lists(1_000_000),
        2_000,
        "sqrt 1000 * 2 inside the clamp"
    );
    assert_eq!(
        ivfflat_lists(4_000_000),
        4_000,
        "sqrt 2000 * 2 hits the ceiling"
    );
    assert_eq!(
        ivfflat_lists(1_000_000_000),
        4_000,
        "ceiling holds for large tables"
    );
}
