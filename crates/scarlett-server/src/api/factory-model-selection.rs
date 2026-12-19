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
    fn shipped_selection_fixture_cases() -> Result<(), Box<dyn std::error::Error>> {
        let fixtures: Vec<Fixture> = serde_json::from_str(include_str!(
            "../../../../rust/parity/factory-model-selection-fixtures.json"
        ))?;
        for fixture in fixtures {
            let selected = resolve_model_selection(
                fixture.set.model_packs.as_array().unwrap(),
                fixture.set.default_model_pack_id.as_str(),
                fixture
                    .stored
                    .as_ref()
                    .and_then(parse_stored_model_selection),
                fixture
                    .session_model_id
                    .as_deref()
                    .filter(|id| !id.is_empty()),
            );
            assert_eq!(
                selected.and_then(|pack| pack.get("id")?.as_str()),
                fixture.selected_pack_id.as_deref(),
                "{}",
                fixture.name
            );
            if let Some(expected_model_id) = fixture.expected_first_model_id {
                assert_eq!(
                    selected.and_then(|pack| pack.get("models")?.get(0)?.get("modelId")?.as_str()),
                    Some(expected_model_id.as_str()),
                    "{}",
                    fixture.name
                );
            }
        }
        Ok(())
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
