//! Replays `replaceOrAppendThreadSection` from the `@mastra/memory` dist (`src-CHDmfrJu.js:34024`)
//! against `fixtures/thread-section-dist-vectors.json`. Each `expected` is the output of the dist
//! method itself, called through a harness that extracts the method body from the dist source;
//! each `separator` is the dist's `createMessageBoundary` output (or `"\n\n"`).

use mastra_om::observe::thread_section::replace_or_append_thread_section;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn field<'a>(case: &'a Value, key: &str) -> Result<&'a str, String> {
    case.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("case missing string field {key}"))
}

#[test]
fn replace_or_append_thread_section_matches_dist_vectors() -> TestResult {
    let vectors: Value =
        serde_json::from_str(include_str!("fixtures/thread-section-dist-vectors.json"))?;
    let cases = vectors.as_array().ok_or("vectors must be an array")?;
    assert_eq!(cases.len(), 15, "fixture case count");
    for case in cases {
        let name = field(case, "name")?;
        let actual = replace_or_append_thread_section(
            field(case, "existing")?,
            field(case, "newSection")?,
            field(case, "separator")?,
        );
        assert_eq!(actual, field(case, "expected")?, "case {name}");
    }
    Ok(())
}
