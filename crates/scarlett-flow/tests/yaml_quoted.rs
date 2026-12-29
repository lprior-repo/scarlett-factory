use scarlett_flow::yaml_guard;

#[test]
fn quoted_unicode_escapes_and_literal_punctuation_are_legal_in_flow_mappings() {
    let document =
        yaml_guard::parse("root: {\"\\u00e9/~\": \"literal: , {} #\", \"punctuation\": \"[x]\"}\n")
            .unwrap();

    assert_eq!(document.value["root"]["é/~"], "literal: , {} #");
    assert_eq!(document.value["root"]["punctuation"], "[x]");
    assert!(document.locations.contains_key("/root/é~1~0"));
}

#[test]
fn duplicate_keys_after_unicode_escape_decoding_report_the_second_flow_key() {
    let error = yaml_guard::parse("root: {\"\\u00e9/~\": 1,\n      \"é/~\": 2}\n").unwrap_err();

    assert!(error.message.contains("duplicate key: é/~"));
    assert_eq!(error.line, 2);
    assert_eq!(error.column, 7);
}

#[test]
fn duplicate_quoted_unicode_keys_report_their_structural_location() {
    let error = yaml_guard::parse("root: {\"é\": {\"a/b\": 1, \"a/b\": 2}}\n").unwrap_err();

    assert!(error.message.contains("duplicate key: a/b"));
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 24);
}

#[test]
fn anchors_are_rejected_inside_quoted_unicode_flow_mappings() {
    let error = yaml_guard::parse("{\"é/~\": &value \"literal: []\"}\n").unwrap_err();

    assert!(error.message.contains("anchors and aliases are forbidden"));
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 9);
}

#[test]
fn aliases_are_rejected_inside_quoted_unicode_flow_mappings() {
    let error = yaml_guard::parse("{\"é/~\": *value}\n").unwrap_err();

    assert!(error.message.contains("anchors and aliases are forbidden"));
    assert_eq!(error.line, 1);
    assert_eq!(error.column, 9);
}
