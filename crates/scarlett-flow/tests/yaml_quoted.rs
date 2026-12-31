use scarlett_flow::yaml_guard;

#[test]
fn quoted_unicode_escapes_and_literal_punctuation_are_legal_in_flow_mappings(
) -> Result<(), yaml_guard::Error> {
    let document = yaml_guard::parse(
        "root: {\"\\u00e9/~\": \"literal: , {} #\", \"punctuation\": \"[x]\"}\n",
    )?;
    assert_eq!(document.value["root"]["é/~"], "literal: , {} #");
    assert_eq!(document.value["root"]["punctuation"], "[x]");
    assert!(document.locations.contains_key("/root/é~1~0"));
    Ok(())
}

#[test]
fn duplicate_keys_after_unicode_escape_decoding_report_the_second_flow_key(
) -> Result<(), yaml_guard::Error> {
    let error = match yaml_guard::parse("root: {\"\\u00e9/~\": 1,\n      \"é/~\": 2}\n") {
        Ok(_) => {
            return Err(yaml_guard::Error {
                message: "expected duplicate key error".to_owned(),
                line: 0,
                column: 0,
            })
        }
        Err(error) => error,
    };
    assert!(error.message.contains("duplicate key: é/~"));
    assert_eq!(error.line, 2);
    assert_eq!(error.column, 7);
    Ok(())
}

#[test]
fn duplicate_quoted_unicode_keys_report_their_structural_location() -> Result<(), yaml_guard::Error>
{
    let error = match yaml_guard::parse("root: {\"é\": {\"a/b\": 1, \"a/b\": 2}}\n") {
        Ok(_) => {
            return Err(yaml_guard::Error {
                message: "expected duplicate key error".to_owned(),
                line: 0,
                column: 0,
            })
        }
        Err(error) => error,
    };
    assert!(error.message.contains("duplicate key: a/b"));
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 24);
    Ok(())
}

#[test]
fn anchors_are_rejected_inside_quoted_unicode_flow_mappings() -> Result<(), yaml_guard::Error> {
    let error = match yaml_guard::parse("{\"é/~\": &value \"literal: []\"}\n") {
        Ok(_) => {
            return Err(yaml_guard::Error {
                message: "expected anchor rejection".to_owned(),
                line: 0,
                column: 0,
            })
        }
        Err(error) => error,
    };
    assert!(error.message.contains("anchors and aliases are forbidden"));
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 9);
    Ok(())
}

#[test]
fn aliases_are_rejected_inside_quoted_unicode_flow_mappings() -> Result<(), yaml_guard::Error> {
    let error = match yaml_guard::parse("{\"é/~\": *value}\n") {
        Ok(_) => {
            return Err(yaml_guard::Error {
                message: "expected alias rejection".to_owned(),
                line: 0,
                column: 0,
            })
        }
        Err(error) => error,
    };
    assert!(error.message.contains("anchors and aliases are forbidden"));
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 9);
    Ok(())
}
