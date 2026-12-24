use scarlett_core::contracts::provider_registry::{refresh, render, types};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::error::Error;
use std::path::Path;

#[path = "../../../scarlett-runtime/tests/fixture_yaml.rs"]
mod fixture_yaml;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/contracts/fixtures/provider_registry"
);

fn parse(relative: &str) -> Result<Value, Box<dyn Error>> {
    fixture_yaml::read(Path::new(FIXTURES).join(relative))
}

fn assert_json_matches_fixture(actual: &str, fixture: &str) -> TestResult {
    let actual: Value = serde_json::from_str(actual)?;
    let expected: Value = parse(fixture)?;
    assert_eq!(
        serde_json::to_string(&actual)?,
        serde_json::to_string(&expected)?
    );
    Ok(())
}

#[test]
fn registry_json_files_match_original_values() -> TestResult {
    let registry = refresh(
        &parse("models-dev-api.yaml")?,
        &parse("netlify-providers.yaml")?,
    )?;
    assert_json_matches_fixture(
        &render::registry_json(&registry, true),
        "expected/global-provider-registry.yaml",
    )?;
    assert_json_matches_fixture(
        &render::registry_json(&registry, false),
        "expected/dist-provider-registry.yaml",
    )?;
    Ok(())
}

#[test]
fn types_file_matches_original_digest() -> TestResult {
    let registry = refresh(
        &parse("models-dev-api.yaml")?,
        &parse("netlify-providers.yaml")?,
    )?;
    let digest = Sha256::digest(types::types_content(&registry.models));
    assert_eq!(
        format!("{digest:x}"),
        std::fs::read_to_string(Path::new(FIXTURES).join("expected/provider-types.sha256"))?
            .trim_end()
    );
    Ok(())
}

#[test]
fn capability_files_match_original_values() -> TestResult {
    let registry = refresh(
        &parse("models-dev-api.yaml")?,
        &parse("netlify-providers.yaml")?,
    )?;
    let files = render::capability_files(&registry.capabilities)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let mut names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["netlify.json", "zeta.json"]);
    for (name, body) in &files {
        assert_json_matches_fixture(
            body,
            &format!(
                "expected/capabilities/{}.yaml",
                name.trim_end_matches(".json")
            ),
        )?;
    }
    Ok(())
}

#[test]
fn string_models_expand_to_utf16_unit_ids_like_object_entries() -> TestResult {
    let data = serde_json::json!({
        "anthropic": {
            "api": "https://a",
            "env": ["ANTHROPIC_API_KEY"],
            "npm": "@ai-sdk/anthropic",
            "models": "\u{1F600}"
        }
    });
    let gateway = scarlett_core::contracts::provider_registry::models_dev::fetch_providers(&data)?;
    let (_, config) = gateway
        .providers
        .iter()
        .find(|(id, _)| id == "anthropic")
        .ok_or("anthropic must be kept")?;
    assert_eq!(config["models"], serde_json::json!(["0", "1"]));
    Ok(())
}

#[test]
fn empty_string_models_drop_the_provider_like_object_entries() -> TestResult {
    let data = serde_json::json!({
        "anthropic": {
            "api": "https://a",
            "env": ["ANTHROPIC_API_KEY"],
            "npm": "@ai-sdk/anthropic",
            "models": ""
        }
    });
    let gateway = scarlett_core::contracts::provider_registry::models_dev::fetch_providers(&data)?;
    assert!(gateway.providers.iter().all(|(id, _)| id != "anthropic"));
    Ok(())
}

#[test]
fn lone_surrogate_model_ids_round_trip_as_lowercase_escapes() -> TestResult {
    let value =
        scarlett_core::contracts::js_json::parse_js_json(r#"{"models":["x/\ud83d","y/ok"]}"#)?;
    let mut out = String::new();
    scarlett_core::contracts::js_json::write_js_value(&value, &mut out);
    assert_eq!(out, r#"{"models":["x/\ud83d","y/ok"]}"#);
    Ok(())
}

#[test]
fn stand_in_block_code_points_round_trip_beside_lone_surrogate() -> TestResult {
    let input = "{\"models\":[\"x/\u{10FFFF}\u{F0000}\u{F07FF}\\ud83d\",\"y/ok\"]}";
    let value = scarlett_core::contracts::js_json::parse_js_json(input)?;
    let mut out = String::new();
    scarlett_core::contracts::js_json::write_js_value(&value, &mut out);
    assert_eq!(
        out,
        "{\"models\":[\"x/\u{10FFFF}\u{F0000}\u{F07FF}\\ud83d\",\"y/ok\"]}"
    );
    Ok(())
}

#[test]
fn stand_in_block_code_points_survive_in_types_file() -> TestResult {
    let input = "{\"openrouter\":[\"x/\u{10FFFF}\u{F0000}\u{F07FF}\\ud83d\",\"y/ok\"]}";
    let Value::Object(map) = scarlett_core::contracts::js_json::parse_js_json(input)? else {
        return Err("models map is not an object".into());
    };
    let types = types::types_content(&map);
    assert!(types.contains(
        "readonly openrouter: readonly ['x/\u{10FFFF}\u{F0000}\u{F07FF}\u{fffd}', 'y/ok'];"
    ));
    Ok(())
}

#[test]
fn lone_surrogate_model_ids_become_replacement_in_types_file() -> TestResult {
    let models =
        scarlett_core::contracts::js_json::parse_js_json(r#"{"openrouter":["x/\ud83d","y/ok"]}"#)?;
    let Value::Object(map) = models else {
        return Err("models map is not an object".into());
    };
    let types = types::types_content(&map);
    assert!(types.contains("readonly openrouter: readonly ['x/\u{fffd}', 'y/ok'];"));
    Ok(())
}
