//! Byte-equal replay of the models.dev + Netlify registry refresh against the recorded shipped-original output
//! (tests/fixtures/provider_registry/record-original.mjs).

use mastra_contracts::provider_registry::{refresh, render, types};
use serde_json::Value;
use std::error::Error;
use std::path::Path;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/provider_registry"
);

fn read_fixture(relative: &str) -> Result<String, Box<dyn Error>> {
    Ok(std::fs::read_to_string(Path::new(FIXTURES).join(relative))?)
}

fn parse(relative: &str) -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(&read_fixture(relative)?)?)
}

#[test]
fn registry_json_files_match_original_bytes() -> TestResult {
    let registry = refresh(
        &parse("models-dev-api.json")?,
        &parse("netlify-providers.json")?,
    )?;
    assert_eq!(
        render::registry_json(&registry, true),
        read_fixture("expected/global-provider-registry.json")?
    );
    assert_eq!(
        render::registry_json(&registry, false),
        read_fixture("expected/dist-provider-registry.json")?
    );
    Ok(())
}

#[test]
fn types_file_matches_original_bytes() -> TestResult {
    let registry = refresh(
        &parse("models-dev-api.json")?,
        &parse("netlify-providers.json")?,
    )?;
    assert_eq!(
        types::types_content(&registry.models),
        read_fixture("expected/provider-types.generated.d.ts")?
    );
    Ok(())
}

#[test]
fn capability_files_match_original_bytes() -> TestResult {
    let registry = refresh(
        &parse("models-dev-api.json")?,
        &parse("netlify-providers.json")?,
    )?;
    let files = render::capability_files(&registry.capabilities)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let mut names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["netlify.json", "zeta.json"]);
    for (name, body) in &files {
        assert_eq!(
            body,
            &read_fixture(&format!("expected/capabilities/{name}"))?,
            "capability file {name}"
        );
    }
    Ok(())
}

/// `Object.entries` on a string yields one entry per UTF-16 code unit, so a non-BMP character gives two model IDs
/// (netlify-BT7R5zDf.js:53930-53932). The recorded original keeps `anthropic` with IDs `["0", "1"]`.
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
    let gateway = mastra_contracts::provider_registry::models_dev::fetch_providers(&data)?;
    let (_, config) = gateway
        .providers
        .iter()
        .find(|(id, _)| id == "anthropic")
        .ok_or("anthropic must be kept")?;
    assert_eq!(config["models"], serde_json::json!(["0", "1"]));
    Ok(())
}

/// An empty string has no entries, so the original drops the provider.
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
    let gateway = mastra_contracts::provider_registry::models_dev::fetch_providers(&data)?;
    assert!(gateway.providers.iter().all(|(id, _)| id != "anthropic"));
    Ok(())
}

/// The recorded original (`JSON.parse` then `JSON.stringify`) writes a lone surrogate back as the lowercase escape
/// `\ud83d` (recorded `registry-generator` writer output with model `"x/\ud83d"`), not as the raw code unit.
#[test]
fn lone_surrogate_model_ids_round_trip_as_lowercase_escapes() -> TestResult {
    let value = mastra_contracts::js_json::parse_js_json(r#"{"models":["x/\ud83d","y/ok"]}"#)?;
    let mut out = String::new();
    mastra_contracts::js_json::write_js_value(&value, &mut out);
    assert_eq!(out, r#"{"models":["x/\ud83d","y/ok"]}"#);
    Ok(())
}

/// Stand-in-block and escape code points are ordinary text: a value holding U+10FFFF, U+F0000 and U+F07FF next to a
/// lone surrogate round-trips exactly. Recorded from Node (`JSON.parse` then `JSON.stringify`) with input
/// `{"models":["x/\u{10FFFF}\u{F0000}\u{F07FF}\ud83d","y/ok"]}`, giving the same bytes, with the lone surrogate as the
/// lowercase escape `\ud83d`.
#[test]
fn stand_in_block_code_points_round_trip_beside_lone_surrogate() -> TestResult {
    let input = "{\"models\":[\"x/\u{10FFFF}\u{F0000}\u{F07FF}\\ud83d\",\"y/ok\"]}";
    let value = mastra_contracts::js_json::parse_js_json(input)?;
    let mut out = String::new();
    mastra_contracts::js_json::write_js_value(&value, &mut out);
    assert_eq!(
        out,
        "{\"models\":[\"x/\u{10FFFF}\u{F0000}\u{F07FF}\\ud83d\",\"y/ok\"]}"
    );
    Ok(())
}

/// The recorded `.d.ts` for the same model ID writes the stand-in-block code points through unchanged and the lone
/// surrogate as U+FFFD (recorded `t.d.ts` line `readonly openrouter: readonly ['x/\u{10FFFF}\u{F0000}\u{F07FF}\u{FFFD}', 'y/ok'];`).
#[test]
fn stand_in_block_code_points_survive_in_types_file() -> TestResult {
    let input = "{\"openrouter\":[\"x/\u{10FFFF}\u{F0000}\u{F07FF}\\ud83d\",\"y/ok\"]}";
    let Value::Object(map) = mastra_contracts::js_json::parse_js_json(input)? else {
        return Err("models map is not an object".into());
    };
    let types = types::types_content(&map);
    assert!(types.contains(
        "readonly openrouter: readonly ['x/\u{10FFFF}\u{F0000}\u{F07FF}\u{fffd}', 'y/ok'];"
    ));
    Ok(())
}

/// The recorded `.d.ts` writer emits a lone surrogate in a model ID as U+FFFD (`EF BF BD`), so the file stays
/// valid UTF-8 (recorded `t.d.ts` line `readonly openrouter: readonly ['x/\uFFFD', 'y/ok'];`).
#[test]
fn lone_surrogate_model_ids_become_replacement_in_types_file() -> TestResult {
    let models = mastra_contracts::js_json::parse_js_json(r#"{"openrouter":["x/\ud83d","y/ok"]}"#)?;
    let Value::Object(map) = models else {
        return Err("models map is not an object".into());
    };
    let types = types::types_content(&map);
    assert!(types.contains("readonly openrouter: readonly ['x/\u{fffd}', 'y/ok'];"));
    Ok(())
}

/// `models: [...openrouterConfig.models]` (provider-registry-B9YvVrng.js:129,146) yields one element per code point.
/// Recorded from Node 24.14.0 with `models` = `"\u{10FFFF}"`: one element, U+10FFFF. The stored form escapes that
/// literal, so the element is the escape marker followed by the character.
#[test]
fn mastra_v1_string_models_spread_one_element_for_u10ffff() -> TestResult {
    let registry = mastra_contracts::js_json::parse_js_json(
        r#"{"providers":{"openrouter":{"models":"\udbff\udfff"}}}"#,
    )?;
    let gateway = mastra_contracts::provider_registry::mastra::bundled_v1(Some(&registry))?;
    let (_, config) = gateway
        .providers
        .iter()
        .find(|(id, _)| id == "mastra")
        .ok_or("mastra provider must be present")?;
    assert_eq!(
        config["models"],
        serde_json::json!(["\u{10FFFF}\u{10FFFF}"])
    );
    Ok(())
}

/// Mixed string `"\uD83D" + U+F0000 + "a"` spreads to three elements (recorded from Node 24.14.0: `"\ud83d"`,
/// U+F0000, `"a"`). The lone surrogate is one stand-in, and the literal U+F0000 is escaped.
#[test]
fn mastra_v1_string_models_spread_lone_surrogate_and_stand_in_block_as_elements() -> TestResult {
    let registry = mastra_contracts::js_json::parse_js_json(
        r#"{"providers":{"openrouter":{"models":"\ud83d\udb80\udc00a"}}}"#,
    )?;
    let gateway = mastra_contracts::provider_registry::mastra::bundled_v1(Some(&registry))?;
    let (_, config) = gateway
        .providers
        .iter()
        .find(|(id, _)| id == "mastra")
        .ok_or("mastra provider must be present")?;
    assert_eq!(
        config["models"],
        serde_json::json!(["\u{F003D}", "\u{10FFFF}\u{F0000}", "a"])
    );
    Ok(())
}
