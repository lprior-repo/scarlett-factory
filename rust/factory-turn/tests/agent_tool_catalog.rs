//! The native tool catalog matches the original's tools for every agent it
//! registers: names, ids, descriptions, approval flags, input JSON Schemas and
//! their order, as recorded from the shipped original.

use std::error::Error;

use factory_turn::agent_catalog::{CODE_AGENT, Entry, WORKFLOW_BUILDER};
use serde_json::Value;

const REGISTRY: &str = include_str!("../../parity/factory-mastra-registry.json");

type Row = (String, String, String, bool, String);

fn row_from_native(entry: &Entry) -> Result<Row, Box<dyn Error>> {
    let schema: Value = serde_json::from_str(entry.input_schema)?;
    Ok((
        entry.name.to_owned(),
        entry.id.to_owned(),
        entry.description.to_owned(),
        entry.require_approval,
        serde_json::to_string(&schema)?,
    ))
}

/// The original's tools for one agent, in the order it registers them.
fn original_rows(agent: &str) -> Result<Vec<Row>, Box<dyn Error>> {
    let registry: Value = serde_json::from_str(REGISTRY)?;
    let tools = registry["agents"][agent]["tools"]
        .as_object()
        .ok_or("registry agent has no tools object")?;
    tools
        .iter()
        .map(|(name, tool)| {
            // The registry stores the Mastra-serialized schema as a JSON string
            // whose `json` member is the JSON Schema the provider receives.
            let wrapper: Value = serde_json::from_str(
                tool["inputSchema"]
                    .as_str()
                    .ok_or("registry inputSchema is not a string")?,
            )?;
            Ok((
                name.clone(),
                tool["id"]
                    .as_str()
                    .ok_or("registry tool has no id")?
                    .to_owned(),
                tool["description"]
                    .as_str()
                    .ok_or("registry tool has no description")?
                    .to_owned(),
                tool["requireApproval"].as_bool().unwrap_or(false),
                serde_json::to_string(&wrapper["json"])?,
            ))
        })
        .collect()
}

fn native_rows(entries: &[Entry]) -> Result<Vec<Row>, Box<dyn Error>> {
    entries.iter().map(row_from_native).collect()
}

#[test]
fn code_agent_catalog_matches_original() -> Result<(), Box<dyn Error>> {
    assert_eq!(native_rows(CODE_AGENT)?, original_rows("code-agent")?);
    Ok(())
}

#[test]
fn workflow_builder_catalog_matches_original() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        native_rows(WORKFLOW_BUILDER)?,
        original_rows("workflow-builder")?
    );
    Ok(())
}
