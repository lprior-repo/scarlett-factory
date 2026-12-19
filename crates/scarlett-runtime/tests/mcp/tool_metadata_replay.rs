use std::{error::Error, io};

use scarlett_runtime::mcp::{
    FACTORY_TOOL_ANNOTATIONS, McpToolMetadata, tool_annotations, visible_tool_metadata,
};
use serde_json::{Map, Value};

const METADATA_FIXTURE: &str = include_str!("fixtures/tool_metadata.json");
const MCP_FIXTURE: &str = include_str!("fixtures/mcp_replay.json");

type TestResult = Result<(), Box<dyn Error>>;

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    io::Error::other(message.into()).into()
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(key)
        .ok_or_else(|| fail(format!("missing field {key}")))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail(format!("field {key} is not an array")))
}

fn strings(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or_else(|| fail("expected an array of strings"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| fail("expected a string"))
        })
        .collect()
}

fn serialized(value: &Value) -> Result<String, Box<dyn Error>> {
    Ok(serde_json::to_string(value)?)
}

fn metadata_values(metadata: &[McpToolMetadata]) -> Value {
    Value::Array(metadata.iter().map(McpToolMetadata::to_value).collect())
}

#[test]
fn annotation_table_matches_original_property_order_and_omissions() -> TestResult {
    let fixture: Value = serde_json::from_str(METADATA_FIXTURE)?;
    let actual = FACTORY_TOOL_ANNOTATIONS
        .iter()
        .map(|(name, annotations)| {
            let mut entry = Map::new();
            entry.insert("name".to_owned(), Value::String((*name).to_owned()));
            entry.insert("annotations".to_owned(), annotations.to_value());
            Value::Object(entry)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        serde_json::to_string(&Value::Array(actual))?,
        serialized(field(&fixture, "annotations")?)?
    );
    let message_origin = tool_annotations("factory_message_origin")
        .ok_or_else(|| fail("message-origin annotation is unavailable"))?;
    let captured_message_origin = array(&fixture, "annotations")?
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some("factory_message_origin"))
        .ok_or_else(|| fail("message-origin annotation was not captured"))?;
    assert_eq!(
        serde_json::to_string(&message_origin.to_value())?,
        serialized(field(captured_message_origin, "annotations")?)?
    );
    Ok(())
}

#[test]
fn tool_exposure_matches_create_factory_mcp_tools() -> TestResult {
    let captured: Value = serde_json::from_str(METADATA_FIXTURE)?;
    let mcp_fixture: Value = serde_json::from_str(MCP_FIXTURE)?;
    let raw_names = strings(field(&mcp_fixture, "rawFactoryToolNames")?)?;
    let raw_refs: Vec<&str> = raw_names.iter().map(String::as_str).collect();
    let exposure = field(&captured, "exposure")?;
    let scenarios = [
        ("unspecified", None),
        ("persistedTrue", Some(true)),
        ("persistedFalse", Some(false)),
        ("persistedNull", None),
    ];
    for (name, persisted_session) in scenarios {
        let actual = metadata_values(&visible_tool_metadata(&raw_refs, persisted_session));
        assert_eq!(
            serialized(&actual)?,
            serialized(field(exposure, name)?)?,
            "tool exposure {name}"
        );
    }
    Ok(())
}
