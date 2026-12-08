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
    let files = render::capability_files(&registry.capabilities);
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
