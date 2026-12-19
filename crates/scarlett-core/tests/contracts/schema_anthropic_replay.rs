use scarlett_core::contracts::schema_anthropic_union::merge_top_level_object_union;
use serde_json::Value;

#[test]
fn replays_pinned_anthropic_union_postprocess_outcomes() -> Result<(), Box<dyn std::error::Error>> {
    let mut count = 0;
    for (line_number, line) in include_str!("parity/schema_anthropic.jsonl")
        .lines()
        .enumerate()
    {
        let case: Value = serde_json::from_str(line)?;
        let label = case["case"].as_str().ok_or("missing case label")?;
        let io = case["io"].as_str().ok_or("missing conversion direction")?;
        let mut actual = case
            .get("input")
            .cloned()
            .ok_or("missing converted JSON Schema")?;
        let expected = case.get("expected").ok_or("missing upstream output")?;
        let source = case.get("source").ok_or("missing capture provenance")?;
        assert_eq!(source["package"], "@mastra/schema-compat");
        assert_eq!(source["version"], "1.4.1");
        assert_eq!(source["commit"], "f342fd8c07f68339b254d15efa4ce91028efb116");

        merge_top_level_object_union(&mut actual, io == "input");
        assert_eq!(&actual, expected, "case line {} ({label})", line_number + 1);
        count += 1;
    }
    assert_eq!(count, 9);
    Ok(())
}
