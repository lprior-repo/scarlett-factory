use scarlett_flow::yaml_guard::{self, Location};

#[test]
fn nested_duplicate_reports_original_line_and_column() {
    let error =
        yaml_guard::parse("root:\n  branch:\n    value: one\n    value: two\n").unwrap_err();

    assert_eq!(error.line, 4);
    assert_eq!(error.column, 5);
}

#[test]
fn sequence_duplicate_reports_nested_original_position() {
    let error = yaml_guard::parse("items:\n  - name: first\n    name: second\n").unwrap_err();

    assert_eq!(error.line, 3);
    assert_eq!(error.column, 5);
}

#[test]
fn locations_use_rfc6901_escaped_pointers() {
    let document = yaml_guard::parse("a/b:\n  tilde~key: value\n").unwrap();

    assert_eq!(
        document.locations["/a~1b/tilde~0key"],
        Location {
            line: 2,
            column: 14
        }
    );
    assert_eq!(document.value["a/b"]["tilde~key"], "value");
}

#[test]
fn multibyte_keys_keep_their_original_line_and_column() {
    let document = yaml_guard::parse("é:\n  ü: value\n").unwrap();

    assert_eq!(document.locations["/é"], Location { line: 2, column: 3 });
    assert_eq!(document.locations["/é/ü"], Location { line: 2, column: 6 });
    assert_eq!(document.value["é"]["ü"], "value");
}

#[test]
fn sequence_element_locations_are_recorded_by_index() {
    let document = yaml_guard::parse("items:\n  - first\n  - second\n").unwrap();

    assert_eq!(
        document.locations["/items/0"],
        Location { line: 2, column: 5 }
    );
    assert_eq!(
        document.locations["/items/1"],
        Location { line: 3, column: 5 }
    );
}

#[test]
fn crlf_input_preserves_yaml_line_and_column_positions() {
    let document = yaml_guard::parse("first: one\r\nsecond:\r\n  nested: two\r\n").unwrap();

    assert_eq!(
        document.locations["/second/nested"],
        Location {
            line: 3,
            column: 11
        }
    );
}
