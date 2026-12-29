use scarlett_flow::yaml_guard::{self, Location};

#[test]
fn explicit_indent_and_strip_chomping_preserve_block_content() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse("payload: |2-\n  first\n    second\nnext: value\n")?;

    assert_eq!(document.value["payload"], "first\n  second");
    assert_eq!(document.value["next"], "value");
    Ok(())
}

#[test]
fn keep_chomping_preserves_blank_lines_in_a_literal_block() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse("payload: |+\n  first\n\nnext: value\n")?;

    assert_eq!(document.value["payload"], "first\n\n");
    assert_eq!(document.value["next"], "value");
    Ok(())
}

#[test]
fn markers_and_anchor_like_text_inside_block_are_literal() -> Result<(), yaml_guard::Error> {
    let document =
        yaml_guard::parse("script: |-\n  ---\n  ...\n  &anchor: literal\n  copied: *anchor\n")?;

    assert_eq!(
        document.value["script"],
        "---\n...\n&anchor: literal\ncopied: *anchor"
    );
    Ok(())
}

#[test]
fn second_document_marker_outside_block_is_rejected() {
    let error = yaml_guard::parse("script: |-\n  ---\n  ...\n---\nname: second\n").unwrap_err();

    assert!(error.message.contains("multiple documents"));
    assert_eq!((error.line, error.column), (4, 1));
}

#[test]
fn leading_bom_and_crlf_keep_scalar_locations() -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse("\u{feff}root:\r\n  child: value\r\n")?;

    assert_eq!(
        document.locations["/root/child"],
        Location {
            line: 2,
            column: 10
        }
    );
    assert_eq!(document.value["root"]["child"], "value");
    Ok(())
}
