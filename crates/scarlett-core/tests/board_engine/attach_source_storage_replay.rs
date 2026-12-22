use std::error::Error;

use scarlett_core::board_engine::attach_source::{AttachStep, attach_source_step};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/attach_source_storage.jsonl");

fn expected_step(expected: &Value) -> Result<AttachStep, Box<dyn Error>> {
    Ok(match expected["step"].as_str().ok_or("expected step")? {
        "attached" => AttachStep::Attached,
        "alreadyAttached" => AttachStep::AlreadyAttached,
        "ownedBy" => AttachStep::OwnedBy(
            expected["owner"]
                .as_str()
                .ok_or("ownedBy owner")?
                .to_owned(),
        ),
        "revisionConflict" => AttachStep::RevisionConflict,
        "missing" => AttachStep::Missing,
        other => return Err(format!("unknown step {other}").into()),
    })
}

#[test]
fn attach_source_outcomes_match_storage_oracle() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let fixture: Value = serde_json::from_str(line)?;
        let card = match &fixture["card"] {
            Value::Null => None,
            card => Some((
                card["id"].as_str().ok_or("card id")?,
                card["revision"].as_i64().ok_or("card revision")?,
            )),
        };
        let owner = fixture["owner"].as_str();
        let expected_revision = fixture["expectedRevision"].as_i64();

        let step = attach_source_step(card, owner, expected_revision);
        assert_eq!(step, expected_step(&fixture["expected"])?, "{line}");
        graded += 1;
    }
    assert!(graded > 0, "fixture has no cases");
    Ok(())
}
