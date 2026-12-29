use scarlett_flow::yaml_guard::{self, Location};

#[test]
fn nested_duplicate_reports_original_line_and_column() -> Result<(), yaml_guard::Error> {
    let error = yaml_guard::parse(
        "root:
  branch:
    value: one
    value: two
",
    )
    .err()
    .ok_or_else(|| yaml_guard::Error {
        message: "expected duplicate key error".to_owned(),
        line: 1,
        column: 1,
    })?;

    assert_eq!(error.line, 4);
    assert_eq!(error.column, 5);
    Ok(())
}

#[test]
fn sequence_duplicate_reports_nested_original_position() -> Result<(), yaml_guard::Error> {
    let error = yaml_guard::parse(
        "items:
  - name: first
    name: second
",
    )
    .err()
    .ok_or_else(|| yaml_guard::Error {
        message: "expected duplicate key error".to_owned(),
        line: 1,
        column: 1,
    })?;

    assert_eq!(error.line, 3);
    assert_eq!(error.column, 5);
    Ok(())
}

#[test]
fn locations_use_rfc6901_escaped_pointers() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse(
        "a/b:
  tilde~key: value
",
    )?;

    assert_eq!(
        document.locations["/a~1b/tilde~0key"],
        Location {
            line: 2,
            column: 14
        }
    );
    assert_eq!(document.value["a/b"]["tilde~key"], "value");
    Ok(())
}

#[test]
fn multibyte_keys_keep_their_original_line_and_column() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse(
        "é:
  ü: value
",
    )?;

    assert_eq!(document.locations["/é"], Location { line: 2, column: 3 });
    assert_eq!(document.locations["/é/ü"], Location { line: 2, column: 6 });
    assert_eq!(document.value["é"]["ü"], "value");
    Ok(())
}

#[test]
fn sequence_element_locations_are_recorded_by_index() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse(
        "items:
  - first
  - second
",
    )?;

    assert_eq!(
        document.locations["/items/0"],
        Location { line: 2, column: 5 }
    );
    assert_eq!(
        document.locations["/items/1"],
        Location { line: 3, column: 5 }
    );
    Ok(())
}

#[test]
fn crlf_input_preserves_yaml_line_and_column_positions() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse(
        "first: one
second:
  nested: two
",
    )?;

    assert_eq!(
        document.locations["/second/nested"],
        Location {
            line: 3,
            column: 11
        }
    );
    Ok(())
}
