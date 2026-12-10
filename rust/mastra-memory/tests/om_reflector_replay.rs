//! Replays the reflector captures from the pinned `@mastra/memory` bundle: system and user prompts,
//! compression validation, and reflector section parsing.
use std::{error::Error, io};

use mastra_memory::om::reflector::{
    ExtractorSet, build_reflector_prompt, build_reflector_system_prompt, compression_guidance,
    parse_reflector_section_xml, validate_compression,
};
use serde_json::Value;

const PROMPTS: &str = include_str!("../parity/om/reflector_prompts.json");
const COMPRESSION: &str = include_str!("../parity/om/compression.json");
const SECTIONS: &str = include_str!("../parity/om/reflector_sections.json");

type TestResult = Result<(), Box<dyn Error>>;

fn fixture(source: &str) -> Result<Vec<Value>, serde_json::Error> {
    serde_json::from_str(source)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, io::Error> {
    value[key]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("fixture field `{key}` is not a string")))
}

fn extractor_set(name: &str) -> Result<ExtractorSet, io::Error> {
    match name {
        "empty" => Ok(ExtractorSet::Empty),
        "unconfigured" => Ok(ExtractorSet::Unconfigured),
        other => Err(io::Error::other(format!("unknown extractor set {other:?}"))),
    }
}

#[test]
fn reflector_prompts_match_original() -> TestResult {
    let mut systems = 0;
    let mut users = 0;
    for case in fixture(PROMPTS)? {
        let name = text(&case, "name")?;
        let args = &case["args"];
        let expected = text(&case, "output")?;
        if name.starts_with("system:") {
            let instruction = args["instruction"].as_str();
            let extractors = extractor_set(text(args, "extractors")?)?;
            assert_eq!(
                build_reflector_system_prompt(instruction, extractors),
                expected,
                "system prompt mismatch for {name}"
            );
            systems += 1;
        } else if name.starts_with("user:") {
            let level = args["level"]
                .as_u64()
                .and_then(|level| u8::try_from(level).ok())
                .ok_or_else(|| io::Error::other("fixture level is not a u8"))?;
            let actual = build_reflector_prompt(
                text(args, "observations")?,
                args["manualPrompt"].as_str(),
                level,
                args["skipHints"].as_bool().unwrap_or(false),
            );
            assert_eq!(actual, expected, "user prompt mismatch for {name}");
            users += 1;
        } else {
            return Err(io::Error::other(format!("unexpected fixture {name}")).into());
        }
    }
    assert_eq!(
        (systems, users),
        (6, 3),
        "every reflector prompt fixture must be replayed"
    );
    Ok(())
}

#[test]
fn compression_guidance_levels_match_original() {
    assert_eq!(compression_guidance(0), "");
    assert_eq!(
        compression_guidance(1),
        include_str!("../parity/om/prompts/compression-guidance-1.txt")
    );
    assert_eq!(
        compression_guidance(2),
        include_str!("../parity/om/prompts/compression-guidance-2.txt")
    );
    assert_eq!(
        compression_guidance(3),
        include_str!("../parity/om/prompts/compression-guidance-3.txt")
    );
    assert_eq!(
        compression_guidance(4),
        include_str!("../parity/om/prompts/compression-guidance-4.txt")
    );
}

#[test]
fn compression_validation_matches_original() -> TestResult {
    for case in fixture(COMPRESSION)? {
        let reflected = case["reflectedTokens"]
            .as_f64()
            .ok_or_else(|| io::Error::other("reflectedTokens is not a number"))?;
        let target = case["targetThreshold"]
            .as_f64()
            .ok_or_else(|| io::Error::other("targetThreshold is not a number"))?;
        let expected = case["output"]
            .as_bool()
            .ok_or_else(|| io::Error::other("output is not a bool"))?;
        assert_eq!(validate_compression(reflected, target), expected, "{case}");
    }
    Ok(())
}

#[test]
fn reflector_sections_match_original() -> TestResult {
    let cases = fixture(SECTIONS)?;
    assert_eq!(cases.len(), 17, "every section fixture must be replayed");
    for case in cases {
        let input = text(&case, "input")?;
        let parsed = parse_reflector_section_xml(input);
        assert_eq!(
            parsed.observations,
            text(&case, "observations")?,
            "observations for {input:?}"
        );
        assert_eq!(
            parsed.current_task,
            text(&case, "currentTask")?,
            "currentTask for {input:?}"
        );
        assert_eq!(
            parsed.suggested_response,
            text(&case, "suggestedResponse")?,
            "suggestedResponse for {input:?}"
        );
    }
    Ok(())
}
