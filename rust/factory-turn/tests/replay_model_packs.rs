//! Replays `fixtures/model_packs.json`, captured from the original
//! `model-packs.js` / factory-contract pack logic, against `model_packs`.

use std::error::Error;

use factory_turn::model_packs::{
    DEFAULT_THINKING_LEVEL, FACTORY_MODEL_SELECTION_SETTING, LEGACY_MODEL_PACK_ID,
    MODEL_PACK_MODELS_MAX, MODEL_PACK_NAME_MAX, MODEL_PACKS_MAX, ModelPack, ModelPackSet,
    PackModel, default_model_pack, legacy_model_pack_set, parse_model_id,
    parse_model_selection_request, parse_stored_model_selection, resolve_model_selection,
    with_default_model,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/model_packs.json");

fn pack(id: &str, models: Vec<PackModel>) -> ModelPack {
    ModelPack {
        id: id.into(),
        name: id.into(),
        models,
    }
}

fn model(model_id: &str, thinking_level: Option<&str>) -> PackModel {
    PackModel {
        model_id: model_id.into(),
        thinking_level: thinking_level.map(str::to_owned),
    }
}

/// Mirrors the capture script's named input sets.
fn named_set(name: &str) -> Result<ModelPackSet, String> {
    let set = match name {
        "base" => ModelPackSet {
            model_packs: vec![
                pack(
                    "p1",
                    vec![
                        model("anthropic/a-1", Some("high")),
                        model("openai/o-1", None),
                    ],
                ),
                pack("p2", vec![model("openai/o-2", Some("low"))]),
            ],
            default_model_pack_id: Some("p1".into()),
        },
        "nodefault" => ModelPackSet {
            model_packs: vec![pack("p2", vec![model("x/y", None)])],
            default_model_pack_id: Some("missing".into()),
        },
        "emptyDefault" => ModelPackSet {
            model_packs: vec![pack("p1", vec![])],
            default_model_pack_id: Some("p1".into()),
        },
        other => return Err(format!("unknown set {other}")),
    };
    Ok(set)
}

fn array<'a>(fixture: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    fixture
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array {key}").into())
}

fn text<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(other) => Err(format!("{key} not a string: {other}").into()),
    }
}

fn fixture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(FIXTURE)?)
}

#[test]
fn constants_match_original() -> TestResult {
    let fixture = fixture()?;
    let constants = fixture.get("constants").ok_or("constants")?;
    assert_eq!(
        constants["MODEL_PACK_MODELS_MAX"],
        json!(MODEL_PACK_MODELS_MAX)
    );
    assert_eq!(constants["MODEL_PACKS_MAX"], json!(MODEL_PACKS_MAX));
    assert_eq!(constants["MODEL_PACK_NAME_MAX"], json!(MODEL_PACK_NAME_MAX));
    assert_eq!(
        constants["FACTORY_MODEL_SELECTION_SETTING"],
        json!(FACTORY_MODEL_SELECTION_SETTING)
    );
    assert_eq!(
        constants["LEGACY_MODEL_PACK_ID"],
        json!(LEGACY_MODEL_PACK_ID)
    );
    assert_eq!(
        constants["DEFAULT_THINKING_LEVEL"],
        json!(DEFAULT_THINKING_LEVEL)
    );
    assert_eq!(
        constants["EMPTY_MODEL_PACK_SET"],
        ModelPackSet::empty().to_value()
    );
    Ok(())
}

#[test]
fn parse_stored_matches_original() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "parseStoredModelSelection")? {
        let input = &case["input"];
        let got = parse_stored_model_selection(input).map_or(Value::Null, |v| v.to_value());
        assert_eq!(got, case["output"], "input {input}");
    }
    Ok(())
}

#[test]
fn resolve_model_selection_matches_original() -> TestResult {
    let fixture = fixture()?;
    let cases = array(&fixture, "resolveModelSelection")?;
    assert!(!cases.is_empty());
    for case in cases {
        let name = text(case, "set")?.ok_or("set")?;
        let set = named_set(name)?;
        let stored = match case.get("stored") {
            None | Some(Value::Null) => None,
            Some(value) => Some(parse_stored_model_selection(value).ok_or("stored shape")?),
        };
        let session = text(case, "sessionModelId")?;
        let got = resolve_model_selection(&set, stored.as_ref(), session)
            .map_or(Value::Null, |pack| json!(pack.id));
        assert_eq!(got, case["output"], "case {case}");
    }
    Ok(())
}

#[test]
fn legacy_model_pack_set_matches_original() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "legacyModelPackSet")? {
        let got = legacy_model_pack_set(text(case, "modelId")?, text(case, "thinkingLevel")?);
        assert_eq!(got.to_value(), case["output"], "case {case}");
    }
    Ok(())
}

#[test]
fn with_default_model_matches_original() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "withDefaultModel")? {
        let name = text(case, "set")?.ok_or("set")?;
        let got = with_default_model(
            &named_set(name)?,
            text(case, "modelId")?.ok_or("modelId")?,
            text(case, "thinkingLevel")?,
        );
        assert_eq!(got.to_value(), case["output"], "case {case}");
    }
    Ok(())
}

#[test]
fn default_model_pack_matches_original() -> TestResult {
    let fixture = fixture()?;
    let cases = array(&fixture, "defaultModelPack")?;
    for (name, case) in ["base", "nodefault", "emptyDefault"].iter().zip(cases) {
        let got = default_model_pack(&named_set(name)?).map_or(Value::Null, |p| json!(p.id));
        assert_eq!(got, case["output"], "set {name}");
    }
    Ok(())
}

#[test]
fn model_selection_request_matches_original() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "modelSelectionRequest")? {
        let input = &case["input"];
        let parsed = parse_model_selection_request(input);
        assert_eq!(
            parsed.is_some(),
            case["success"].as_bool().ok_or("success")?,
            "input {input}"
        );
        let got = parsed.map_or(Value::Null, |request| request.to_value());
        assert_eq!(got, case["output"], "input {input}");
    }
    Ok(())
}

#[test]
fn model_id_matches_original() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "modelId")? {
        let raw = case["input"].as_str().ok_or("input")?;
        let got = parse_model_id(raw);
        assert_eq!(
            got.is_some(),
            case["success"].as_bool().ok_or("success")?,
            "input {raw:?}"
        );
        assert_eq!(
            got.map_or(Value::Null, |id| json!(id)),
            case["output"],
            "input {raw:?}"
        );
    }
    Ok(())
}
