use scarlett_core::contracts::model_selection::{
    StoredModelSelection, parse_stored_model_selection, resolve_model_selection,
};
#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::Value;

    use super::{parse_stored_model_selection, resolve_model_selection};

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Fixture {
        name: String,
        set: FixturePackSet,
        stored: Option<Value>,
        session_model_id: Option<String>,
        selected_pack_id: Option<String>,
        expected_first_model_id: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixturePackSet {
        model_packs: Value,
        default_model_pack_id: Value,
    }

    

    #[test]
    fn stored_selection_parser_matches_contract_shape() {
        assert_eq!(
            parse_stored_model_selection(&serde_json::json!({
                "kind": "pack",
                "packId": "p",
                "ignored": true
            })),
            Some(super::StoredModelSelection::NamedPack("p"))
        );
        assert_eq!(
            parse_stored_model_selection(&serde_json::json!({"kind":"pack","packId":""})),
            None
        );
        assert_eq!(
            parse_stored_model_selection(&serde_json::json!({"kind":"unknown"})),
            None
        );
    }
}
