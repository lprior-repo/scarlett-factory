/// Returns whether `schema` is a safe, unquoted PostgreSQL identifier accepted by Fleet runtime SQL.
pub fn is_valid_schema_identifier(schema: &str) -> bool {
    let mut bytes = schema.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && schema.len() <= 63
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::is_valid_schema_identifier;

    #[test]
    fn schema_identifiers_match_postgres_unquoted_identifier_rules() {
        assert!(is_valid_schema_identifier("fleet_test_42"));
        assert!(is_valid_schema_identifier(&format!("_{}", "a".repeat(62))));
        assert!(!is_valid_schema_identifier(""));
        assert!(!is_valid_schema_identifier("9fleet"));
        assert!(!is_valid_schema_identifier("bad.schema"));
        assert!(!is_valid_schema_identifier("é"));
        assert!(!is_valid_schema_identifier(&"a".repeat(64)));
    }
}
