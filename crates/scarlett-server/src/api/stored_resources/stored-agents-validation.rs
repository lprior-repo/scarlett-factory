use std::borrow::Cow;

use axum::http::{Extensions, StatusCode};
use base64::{Engine, alphabet, engine};
use serde_json::{Map, Value, json};
use sqlx::{Executor, Postgres};

use super::{js_trim, mutations::WriteError};
use crate::units::{
    agents::agent_is_registered, responses::compose,
    contract::agent_api::stored_scope::StoredScope,
};

const MAX_AVATAR_BYTES: usize = 524_288;

pub(super) const CODE_AGENT_FIELDS: [&str; 5] = [
    "instructions",
    "tools",
    "integrationTools",
    "mcpClients",
    "requestContextSchema",
];

pub(super) fn prompt_scope(extensions: &Extensions) -> String {
    compose::scope(extensions).to_owned()
}

fn rejected(message: impl Into<Cow<'static, str>>) -> WriteError {
    WriteError::Rejected(StatusCode::BAD_REQUEST, message.into())
}

pub(super) fn check_avatar(body: &Value) -> Result<(), WriteError> {
    let avatar = match body.pointer("/metadata/avatarUrl") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(avatar)) => avatar,
        Some(_) => return Err(rejected("metadata.avatarUrl must be a string")),
    };
    let encoded = avatar
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .filter(|(mime, encoded)| {
            !mime.is_empty()
                && !mime.contains(';')
                && !encoded.is_empty()
                && !encoded.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
        .map(|(_, encoded)| encoded)
        .ok_or_else(|| {
            rejected("metadata.avatarUrl must be a valid data URL (data:<mime>;base64,<data>)")
        })?;
    let lenient = engine::GeneralPurpose::new(
        &alphabet::STANDARD,
        engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let size = lenient
        .decode(encoded)
        .map_err(|_| rejected("metadata.avatarUrl contains invalid base64"))?
        .len();
    if size == 0 {
        return Err(rejected("metadata.avatarUrl is empty"));
    }
    if size > MAX_AVATAR_BYTES {
        return Err(WriteError::Rejected(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("metadata.avatarUrl exceeds {MAX_AVATAR_BYTES}-byte limit (got {size})").into(),
        ));
    }
    Ok(())
}

fn has_instructions(instructions: Option<&Value>) -> bool {
    match instructions {
        Some(Value::String(text)) => !js_trim(text).is_empty(),
        Some(Value::Array(blocks)) => blocks.iter().any(|block| {
            let filled = |key: &str| {
                block[key]
                    .as_str()
                    .is_some_and(|text| !js_trim(text).is_empty())
            };
            if block["type"] == "prompt_block_ref" {
                filled("id")
            } else {
                filled("content")
            }
        }),
        _ => false,
    }
}

pub(super) fn owned_configuration<'a>(
    id: &str,
    body: &'a Value,
) -> Result<Cow<'a, Value>, WriteError> {
    if !agent_is_registered(id) {
        return Ok(Cow::Borrowed(body));
    }
    if !has_instructions(body.get("instructions")) {
        return Err(rejected("Instructions are required"));
    }
    let owned: Map<String, Value> = ["name"]
        .iter()
        .chain(&CODE_AGENT_FIELDS)
        .filter_map(|field| Some(((*field).to_owned(), body.get(*field)?.clone())))
        .collect();
    Ok(Cow::Owned(Value::Object(owned)))
}

pub(super) fn normalize_browser(config: &mut Value) {
    match config.get("browser").and_then(Value::as_bool) {
        Some(true) => config["browser"] = serde_json::json!({"enabled":true}),
        Some(false) => config["browser"] = Value::Null,
        None => {}
    }
}

pub(super) async fn check_prompt_references(
    db: impl Executor<'_, Database = Postgres>,
    scope: &StoredScope,
    prompt_scope: &str,
    instructions: Option<&Value>,
) -> Result<(), WriteError> {
    let Some(blocks) = instructions.and_then(Value::as_array) else {
        return Ok(());
    };
    match compose::check_references(
        db,
        blocks,
        prompt_scope,
        Some(scope.org_id()),
        Some(scope.project_key()),
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(compose::Error::Storage(error)) => Err(error.into()),
        Err(error) => Err(rejected(error.to_string())),
    }
}

fn model_ref(model: &Value) -> Option<(&str, &str)> {
    Some((model["provider"].as_str()?, model["name"].as_str()?))
}

fn entry_ref(entry: &Value) -> Option<(&str, &str)> {
    let model = entry.get("model").unwrap_or(entry);
    Some((model["provider"].as_str()?, model["modelId"].as_str()?))
}

fn first_enabled(list: &[Value]) -> Option<&Value> {
    list.iter().find(|entry| entry["enabled"] != false)
}

pub(super) fn align_models(saved: Option<&Value>, patch: &mut Value) {
    let Some(patch) = patch.as_object_mut() else {
        return;
    };
    let saved_model = saved.and_then(|saved| saved.get("model"));
    let saved_list = saved
        .and_then(|saved| saved.get("modelList"))
        .and_then(Value::as_array);
    let Some(model) = patch.get("model").or(saved_model).filter(|m| m.is_object()) else {
        return;
    };
    let list = match patch.get("modelList") {
        Some(list) => list.as_array(),
        None => saved_list,
    };
    let Some(list) = list.filter(|list| !list.is_empty()) else {
        return;
    };
    if saved.is_none() && list.iter().any(|entry| entry_ref(entry) == model_ref(model)) {
        return;
    }
    let chosen = patch
        .get("model")
        .and_then(model_ref)
        .filter(|chosen| saved_model.and_then(model_ref).as_ref() != Some(chosen));
    if let Some((provider, name)) = chosen {
        let mut list = list.clone();
        let position = list
            .iter()
            .position(|entry| entry_ref(entry) == Some((provider, name)));
        let mut entry = match position {
            Some(position) => list.remove(position),
            None => {
                let mut entry = json!({
                    "id":uuid::Uuid::new_v4().to_string(),
                    "provider":provider,
                    "modelId":name
                });
                if let Some(retries) = list[0].get("maxRetries") {
                    entry["maxRetries"] = retries.clone();
                }
                entry
            }
        };
        entry["enabled"] = json!(true);
        list.insert(0, entry);
        patch.insert("modelList".to_owned(), Value::Array(list));
        return;
    }
    let Some(primary) = patch
        .get("modelList")
        .and_then(Value::as_array)
        .and_then(|list| first_enabled(list))
        .and_then(entry_ref)
    else {
        return;
    };
    if saved_list
        .and_then(|list| first_enabled(list))
        .and_then(entry_ref)
        == Some(primary)
    {
        return;
    }
    let mut model = model.clone();
    model["provider"] = json!(primary.0);
    model["name"] = json!(primary.1);
    patch.insert("model".to_owned(), model);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatars_are_bounded_inline_images() {
        let check = |avatar: Value| match check_avatar(&json!({"metadata":{"avatarUrl":avatar}})) {
            Err(WriteError::Rejected(status, message)) => Some((status.as_u16(), message)),
            _ => None,
        };
        assert_eq!(check(Value::Null), None);
        assert_eq!(check(json!("data:image/png;base64,aGk=")), None);
        let data = |bytes: usize| {
            let encoded = engine::general_purpose::STANDARD.encode(vec![0; bytes]);
            json!(format!("data:image/png;base64,{encoded}"))
        };
        assert_eq!(check(data(MAX_AVATAR_BYTES)), None);
        assert_eq!(
            check(data(MAX_AVATAR_BYTES + 1)),
            Some((
                413,
                "metadata.avatarUrl exceeds 524288-byte limit (got 524289)".into()
            ))
        );
        for (avatar, message) in [
            (json!(1), "metadata.avatarUrl must be a string"),
            (
                json!("https://example.com/a.png"),
                "metadata.avatarUrl must be a valid data URL (data:<mime>;base64,<data>)",
            ),
            (
                json!("data:image/png;base64,***"),
                "metadata.avatarUrl contains invalid base64",
            ),
        ] {
            assert_eq!(check(avatar), Some((400, message.into())));
        }
    }

    #[test]
    fn choosing_a_primary_model_moves_it_to_the_front_of_the_fallback_list() {
        let saved = json!({
            "model":{"provider":"openai","name":"a"},
            "modelList":[
                {"id":"1","provider":"openai","modelId":"a","enabled":true,"maxRetries":3},
                {"id":"2","provider":"openai","modelId":"b","enabled":false}
            ]
        });
        let mut patch = json!({"model":{"provider":"openai","name":"b"}});
        align_models(Some(&saved), &mut patch);
        assert_eq!(patch["modelList"][0]["id"], "2");
        assert_eq!(patch["modelList"][0]["enabled"], true);
        assert_eq!(patch["modelList"][1]["id"], "1");

        let mut added = json!({"model":{"provider":"x","name":"c"}});
        align_models(Some(&saved), &mut added);
        assert_eq!(added["modelList"][0]["modelId"], "c");
        assert_eq!(added["modelList"][0]["maxRetries"], 3);

        let mut same = json!({"model":{"provider":"openai","name":"a","temperature":1}});
        align_models(Some(&saved), &mut same);
        assert!(same.get("modelList").is_none());
    }

    #[test]
    fn changing_the_first_enabled_fallback_changes_the_primary_model() {
        let saved = json!({
            "model":{"provider":"openai","name":"a","temperature":1},
            "modelList":[{"provider":"openai","modelId":"a","enabled":true}]
        });
        let mut patch = json!({"modelList":[
            {"provider":"openai","modelId":"a","enabled":false},
            {"provider":"x","modelId":"b","enabled":true}
        ]});
        align_models(Some(&saved), &mut patch);
        assert_eq!(
            patch["model"],
            json!({"provider":"x","name":"b","temperature":1})
        );
    }
}
