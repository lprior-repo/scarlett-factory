//! Byte-equal replay of the models.dev + Netlify registry refresh against the recorded shipped-original output
//! (tests/fixtures/provider_registry/record-original.mjs).

use mastra_contracts::js_json::{JsStr, concat_js, parse_js_json};
use mastra_contracts::provider_registry::{mastra, netlify, refresh, render, types};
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

/// One recorded case: its name, the parsed `input`, and the parsed `expected`.
type RecordedCase = (String, Value, Value);

/// Node 24.14.0 semantics, recorded by tests/fixtures/provider_registry/record-string-semantics.mjs. Each case's `input`
/// and `expected` are JSON text parsed with `parse_js_json`, so lone surrogates and literal stand-in characters compare in
/// the stored form the Rust side produces.
fn recorded_cases(section: &str) -> Result<Vec<RecordedCase>, Box<dyn Error>> {
    let file = parse("expected/string-semantics.json")?;
    let cases = file[section]
        .as_array()
        .ok_or("recorded section must be an array")?;
    cases
        .iter()
        .map(|case| -> Result<RecordedCase, Box<dyn Error>> {
            let name = recorded_str(case, "name")?;
            Ok((
                name.to_owned(),
                parse_js_json(recorded_str(case, "input")?)?,
                parse_js_json(recorded_str(case, "expected")?)?,
            ))
        })
        .collect()
}

fn recorded_str<'a>(case: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    let text = case
        .get(key)
        .and_then(Value::as_str)
        .ok_or("recorded case field must be a string")?;
    Ok(text)
}

#[test]
fn concat_joins_adjacent_surrogate_halves_like_node() -> TestResult {
    for (name, input, expected) in recorded_cases("concat")? {
        let parts = input
            .as_array()
            .ok_or("concat input must be an array")?
            .iter()
            .map(|part| part.as_str().ok_or("concat part must be a string"))
            .collect::<Result<Vec<_>, _>>()?;
        let joined = concat_js(parts.iter().map(|part| JsStr::new(part)));
        assert_eq!(
            expected.get(0).and_then(Value::as_str),
            Some(joined.as_str()),
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn netlify_model_ids_join_provider_and_model_like_node() -> TestResult {
    for (name, input, expected) in recorded_cases("netlify")? {
        let gateway = netlify::fetch_providers(&input)?;
        let (_, config) = gateway
            .providers
            .iter()
            .find(|(id, _)| id == "netlify")
            .ok_or("netlify provider must be present")?;
        assert_eq!(config["models"], expected, "{name}");
    }
    Ok(())
}

#[test]
fn mastra_v1_spread_of_string_models_matches_node() -> TestResult {
    for (name, input, expected) in recorded_cases("spread")? {
        let gateway = mastra::bundled_v1(Some(&input))?;
        let (_, config) = gateway
            .providers
            .iter()
            .find(|(id, _)| id == "mastra")
            .ok_or("mastra provider must be present")?;
        assert_eq!(config["models"], expected, "{name}");
    }
    Ok(())
}
