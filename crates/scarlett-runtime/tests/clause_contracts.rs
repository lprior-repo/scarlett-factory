use scarlett_core::contract_clauses::ClauseKind;

#[test]
fn a_limit_clause_requires_machine_evidence() {
    assert!(serde_json::from_str::<ClauseKind>(r#"{"type":"limit"}"#).is_err());
}
