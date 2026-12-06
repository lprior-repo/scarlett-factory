//! Factory's model-pack selection, with thread metadata and the current model
//! supplied by the addressed session controller.

use serde_json::Value;

use super::factory_projects::PackSet;

const FACTORY_MODEL_SELECTION_SETTING: &str = "factoryModelSelection";

#[derive(Debug, Eq, PartialEq)]
enum StoredModelSelection<'a> {
    Default,
    Pack(&'a str),
    Model,
}

fn parse_stored_model_selection(value: &Value) -> Option<StoredModelSelection<'_>> {
    match value.get("kind")?.as_str()? {
        "default" => Some(StoredModelSelection::Default),
        "model" => Some(StoredModelSelection::Model),
        "pack" => value
            .get("packId")?
            .as_str()
            .filter(|id| !id.is_empty())
            .map(StoredModelSelection::Pack),
        _ => None,
    }
}

pub(super) fn resolve_model_selection<'a>(
    set: &'a PackSet,
    metadata: Option<&Value>,
    session_model_id: Option<&str>,
) -> Option<&'a Value> {
    let stored = metadata
        .and_then(|metadata| metadata.get(FACTORY_MODEL_SELECTION_SETTING))
        .and_then(parse_stored_model_selection);
    match stored {
        None => set.selected_pack(None).filter(|pack| {
            let first_model_id = pack
                .get("models")
                .and_then(|models| models.get(0))
                .and_then(|model| model.get("modelId"));
            match session_model_id.filter(|model| !model.is_empty()) {
                Some(model) => first_model_id.and_then(Value::as_str) == Some(model),
                None => first_model_id.is_none(),
            }
        }),
        Some(StoredModelSelection::Model) => None,
        Some(StoredModelSelection::Default) => set.selected_pack(None),
        Some(StoredModelSelection::Pack(pack_id)) => set.selected_pack(Some(pack_id)),
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::{PackSet, parse_stored_model_selection, resolve_model_selection};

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
        let fixtures: Vec<Fixture> =
            serde_json::from_str(include_str!("factory-model-selection-fixtures.json"))?;
        for fixture in fixtures {
            let set = PackSet {
                packs: fixture.set.model_packs,
                default_id: fixture.set.default_model_pack_id,
            };
            let metadata = fixture
                .stored
                .map(|stored| json!({"factoryModelSelection": stored}));
            let selected = resolve_model_selection(
                &set,
                metadata.as_ref(),
                fixture.session_model_id.as_deref(),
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
            Some(super::StoredModelSelection::Pack("p"))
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
