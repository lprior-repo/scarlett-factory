use scarlett_flow::yaml_guard::{self, Location, MAX_SOURCE_BYTES};

fn location(document: &yaml_guard::Document, pointer: &str) -> Location {
    document.locations[pointer]
}

#[test]
fn nested_mapping_locations_are_exact() -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse(
        r#"name: verified-change
nodes:
  implement:
    run: ./implement.sh
    next: verify
  verify:
    join: any"#,
    )?;

    assert_eq!(
        location(&document, "/name"),
        Location { line: 1, column: 7 }
    );
    assert_eq!(
        location(&document, "/nodes/implement/run"),
        Location {
            line: 4,
            column: 10
        }
    );
    assert_eq!(
        location(&document, "/nodes/implement/next"),
        Location {
            line: 5,
            column: 11
        }
    );
    assert_eq!(
        location(&document, "/nodes/verify/join"),
        Location {
            line: 7,
            column: 11
        }
    );
    assert_eq!(
        document.value["nodes"]["implement"]["run"],
        "./implement.sh"
    );
    assert_eq!(document.value["nodes"]["verify"]["join"], "any");
    Ok(())
}

#[test]
fn nested_sequence_and_mapping_locations_are_exact() -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse(
        r#"nodes:
  verify:
    select:
      - when: ${{ status == 'success' }}
        to: review
      - to: report_failure"#,
    )?;

    assert_eq!(
        location(&document, "/nodes/verify/select"),
        Location { line: 4, column: 7 }
    );
    assert_eq!(
        location(&document, "/nodes/verify/select/0"),
        Location { line: 4, column: 9 }
    );
    assert_eq!(
        location(&document, "/nodes/verify/select/0/when"),
        Location {
            line: 4,
            column: 15
        }
    );
    assert_eq!(
        location(&document, "/nodes/verify/select/0/to"),
        Location {
            line: 5,
            column: 13
        }
    );
    assert_eq!(
        location(&document, "/nodes/verify/select/1/to"),
        Location {
            line: 6,
            column: 13
        }
    );
    assert_eq!(
        document.value["nodes"]["verify"]["select"][0]["when"],
        "${{ status == 'success' }}"
    );
    assert_eq!(
        document.value["nodes"]["verify"]["select"][1]["to"],
        "report_failure"
    );
    Ok(())
}

#[test]
fn top_level_sequence_locations_are_exact() -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse("- first\n- second\n- - nested")?;

    assert_eq!(location(&document, "/0"), Location { line: 1, column: 3 });
    assert_eq!(location(&document, "/1"), Location { line: 2, column: 3 });
    assert_eq!(location(&document, "/2"), Location { line: 3, column: 3 });
    assert_eq!(location(&document, "/2/0"), Location { line: 3, column: 5 });
    Ok(())
}

#[test]
fn duplicate_keys_are_rejected_with_the_duplicate_location(
) -> Result<(), Box<dyn std::error::Error>> {
    let error = yaml_guard::parse("a: 1\nb: 2\na: 3\n")
        .err()
        .ok_or("expected parse failure")?;
    assert_eq!(error.line, 3);
    assert_eq!(error.column, 1);
    assert!(error.message.contains("duplicate key"));
    Ok(())
}

#[test]
fn nested_duplicate_keys_are_rejected_with_the_duplicate_location(
) -> Result<(), Box<dyn std::error::Error>> {
    let error = yaml_guard::parse("outer:\n  x: 1\n  x: 2\n")
        .err()
        .ok_or("expected parse failure")?;
    assert_eq!(error.line, 3);
    assert_eq!(error.column, 3);
    assert!(error.message.contains("duplicate key"));
    Ok(())
}

#[test]
fn duplicate_keys_inside_sequence_mappings_are_rejected() -> Result<(), Box<dyn std::error::Error>>
{
    let error = yaml_guard::parse("- name: first\n  name: second\n")
        .err()
        .ok_or("expected parse failure")?;
    assert_eq!(error.line, 2);
    assert!(error.message.contains("duplicate key"));
    Ok(())
}

#[test]
fn multiple_documents_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let error = yaml_guard::parse("a: 1\n---\nb: 2\n")
        .err()
        .ok_or("expected parse failure")?;
    assert_eq!(error.line, 2);
    assert!(error.message.contains("multiple documents"));
    Ok(())
}

#[test]
fn alias_use_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let error = yaml_guard::parse("a: *x\n")
        .err()
        .ok_or("expected parse failure")?;
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 4);
    Ok(())
}

#[test]
fn alias_cycles_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let error = yaml_guard::parse("base: &base\n  child: *base\n")
        .err()
        .ok_or("expected parse failure")?;
    assert!(error.line <= 2);
    assert!(error.message.contains("alias") || error.message.contains("anchor"));
    Ok(())
}

#[test]
fn anchors_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let error = yaml_guard::parse("a: &x 1\n")
        .err()
        .ok_or("expected parse failure")?;
    assert_eq!(error.line, 1);
    assert!(error.message.contains("anchor") || error.message.contains("alias"));
    Ok(())
}

#[test]
fn nesting_deeper_than_sixty_four_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!("{}1{}", "[".repeat(65), "]".repeat(65));
    let error = yaml_guard::parse(&input)
        .err()
        .ok_or("expected parse failure")?;
    assert!(error.message.contains("nesting too deep"));
    Ok(())
}

#[test]
fn nesting_of_sixty_four_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!("{}1{}", "[".repeat(64), "]".repeat(64));
    let document = yaml_guard::parse(&input)?;
    let mut value = &document.value;
    for _ in 0..64 {
        assert!(value.is_array());
        value = &value[0];
    }
    assert_eq!(value, &serde_json::json!(1));
    Ok(())
}

#[test]
fn source_over_one_mib_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!("a: {}", "x".repeat(MAX_SOURCE_BYTES - 2));
    assert_eq!(input.len(), MAX_SOURCE_BYTES + 1);
    let error = yaml_guard::parse(&input)
        .err()
        .ok_or("expected parse failure")?;
    assert!(error.message.contains("too large"));
    Ok(())
}

#[test]
fn source_of_exactly_one_mib_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!("a: {}", "x".repeat(MAX_SOURCE_BYTES - 3));
    assert_eq!(input.len(), MAX_SOURCE_BYTES);
    let document = yaml_guard::parse(&input)?;
    assert!(document.value["a"]
        .as_str()
        .is_some_and(|s| s.len() == MAX_SOURCE_BYTES - 3));
    Ok(())
}

#[test]
fn ordinary_workflow_example_is_accepted_and_expressions_are_unchanged(
) -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse(
        r#"name: verified-change
finish: review
nodes:
  implement:
    run: ./implement.sh
    next: verify
  verify:
    join: any
    budget: { max_firings: 3, timeout: 10m }
    run: ./verify.sh
    select:
      - when: ${{ status == 'success' }}
        to: review
      - when: ${{ generation < 2 }}
        to: verify
        back: true
      - to: report_failure
  review:
    run: ./review.sh
  report_failure:
    run: ./report.sh"#,
    )?;

    assert_eq!(document.value["name"], "verified-change");
    assert_eq!(document.value["finish"], "review");
    assert_eq!(
        document.value["nodes"]["verify"]["budget"]["max_firings"],
        3
    );
    assert_eq!(
        document.value["nodes"]["verify"]["budget"]["timeout"],
        "10m"
    );
    assert_eq!(
        document.value["nodes"]["verify"]["select"][0]["when"],
        "${{ status == 'success' }}"
    );
    assert_eq!(
        document.value["nodes"]["verify"]["select"][1]["when"],
        "${{ generation < 2 }}"
    );
    assert_eq!(document.value["nodes"]["verify"]["select"][1]["back"], true);
    assert_eq!(
        document.value["nodes"]["verify"]["select"][2]["to"],
        "report_failure"
    );
    Ok(())
}

#[test]
fn mapping_insertion_order_is_preserved() -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse("z: 1\na: 2\nm: 3\n")?;
    let object = document
        .value
        .as_object()
        .ok_or("expected mapping object")?;
    let keys: Vec<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(keys, ["z", "a", "m"]);
    Ok(())
}
