//! Assembly of a turn's dynamic tools (`createDynamicTools`): order,
//! precedence, removal, and the provider-facing names and schema bytes
//! recorded from the original's outbound request.

use std::collections::BTreeSet;
use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::dyn_tools::{DynToolSources, PluginTool, WebSearch, assemble};
use factory_turn::turn_registry::Registry;
use factory_turn::turn_tools::{Tool, ToolHandler};
use serde_json::{Value, json};

const RESPONSES: &str = include_str!("../../parity/dyn-tools-responses.jsonl");
const ANTHROPIC: &str = include_str!("../../parity/dyn-tools-anthropic.jsonl");

struct Stub;

impl ToolHandler for Stub {
    fn call(&self, _input: &Value) -> Result<Value, FactoryError> {
        Ok(Value::Null)
    }
}

fn tool(name: &str, description: &str) -> Tool {
    Tool {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: json!({"type": "object"}),
        handler: Box::new(Stub),
    }
}

fn plugin(name: &str, description: &str, background: bool) -> PluginTool {
    PluginTool {
        tool: tool(name, description),
        background,
    }
}

fn sources() -> DynToolSources {
    DynToolSources {
        base: Vec::new(),
        builtin: Vec::new(),
        notification_inbox: None,
        web_search: WebSearch::Absent,
        mcp: Vec::new(),
        extra: Vec::new(),
        plugins: Vec::new(),
        background_tools_enabled: false,
        disabled: Vec::new(),
        denied: Vec::new(),
    }
}

/// The name and description of every assembled tool, in order.
fn listing(sources: DynToolSources) -> Result<Vec<(String, String)>, FactoryError> {
    Ok(assemble(sources)?
        .tools
        .into_iter()
        .map(|tool| (tool.name, tool.description))
        .collect())
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(name, description)| ((*name).to_owned(), (*description).to_owned()))
        .collect()
}

#[test]
fn assembles_base_builtin_inbox_mcp_extra_plugin_in_that_order() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("base_a", "base"), tool("base_b", "base")];
    s.builtin = vec![tool("builtin_a", "builtin")];
    s.notification_inbox = Some(tool("notification_inbox", "inbox"));
    s.mcp = vec![tool("mcp_a", "mcp")];
    s.extra = vec![tool("extra_a", "extra")];
    s.plugins = vec![plugin("plugin_a", "plugin", false)];

    assert_eq!(
        listing(s)?,
        pairs(&[
            ("base_a", "base"),
            ("base_b", "base"),
            ("builtin_a", "builtin"),
            ("notification_inbox", "inbox"),
            ("mcp_a", "mcp"),
            ("extra_a", "extra"),
            ("plugin_a", "plugin"),
        ])
    );
    Ok(())
}

#[test]
fn builtin_overrides_base_in_place_and_keeps_base_position() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("a", "base"), tool("b", "base")];
    s.builtin = vec![tool("a", "builtin")];

    assert_eq!(listing(s)?, pairs(&[("a", "builtin"), ("b", "base")]));
    Ok(())
}

#[test]
fn notification_inbox_overrides_builtin_of_same_name() -> Result<(), FactoryError> {
    let mut s = sources();
    s.builtin = vec![tool("notification_inbox", "builtin")];
    s.notification_inbox = Some(tool("notification_inbox", "inbox"));

    assert_eq!(listing(s)?, pairs(&[("notification_inbox", "inbox")]));
    Ok(())
}

#[test]
fn mcp_overrides_base_and_builtin_of_same_name() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("shared", "base")];
    s.builtin = vec![tool("shared", "builtin")];
    s.mcp = vec![tool("shared", "mcp")];

    assert_eq!(listing(s)?, pairs(&[("shared", "mcp")]));
    Ok(())
}

#[test]
fn provider_route_is_added_before_mcp_so_mcp_wins() -> Result<(), FactoryError> {
    let mut s = sources();
    s.web_search = WebSearch::ProviderRoute(tool("web_search", "route"));
    s.mcp = vec![tool("web_search", "mcp")];

    assert_eq!(listing(s)?, pairs(&[("web_search", "mcp")]));
    Ok(())
}

#[test]
fn provider_route_is_added_when_mcp_does_not_provide_it() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("base_a", "base")];
    s.web_search = WebSearch::ProviderRoute(tool("web_search", "route"));
    s.mcp = vec![tool("mcp_a", "mcp")];

    assert_eq!(
        listing(s)?,
        pairs(&[
            ("base_a", "base"),
            ("web_search", "route"),
            ("mcp_a", "mcp")
        ])
    );
    Ok(())
}

#[test]
fn provider_route_must_be_named_web_search() {
    let mut s = sources();
    s.web_search = WebSearch::ProviderRoute(tool("search", "route"));

    assert!(assemble(s).is_err());
}

#[test]
fn configured_web_tools_are_added_after_mcp() -> Result<(), FactoryError> {
    let mut s = sources();
    s.mcp = vec![tool("mcp_a", "mcp")];
    s.web_search = WebSearch::Configured(vec![tool("web_a", "web"), tool("web_b", "web")]);

    assert_eq!(
        listing(s)?,
        pairs(&[("mcp_a", "mcp"), ("web_a", "web"), ("web_b", "web")])
    );
    Ok(())
}

#[test]
fn mcp_wins_over_configured_web_tool_of_same_name() -> Result<(), FactoryError> {
    let mut s = sources();
    s.mcp = vec![tool("shared", "mcp")];
    s.web_search = WebSearch::Configured(vec![tool("shared", "web")]);

    assert_eq!(listing(s)?, pairs(&[("shared", "mcp")]));
    Ok(())
}

#[test]
fn configured_web_tool_overrides_base_and_keeps_base_position() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("base_a", "base"), tool("shared", "base")];
    s.web_search = WebSearch::Configured(vec![tool("shared", "web")]);

    assert_eq!(listing(s)?, pairs(&[("base_a", "base"), ("shared", "web")]));
    Ok(())
}

#[test]
fn extra_tool_does_not_override_existing_name() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("a", "base")];
    s.extra = vec![tool("a", "extra"), tool("b", "extra")];

    assert_eq!(listing(s)?, pairs(&[("a", "base"), ("b", "extra")]));
    Ok(())
}

#[test]
fn plugin_does_not_override_extra_mcp_or_base() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("base_a", "base")];
    s.mcp = vec![tool("mcp_a", "mcp")];
    s.extra = vec![tool("extra_a", "extra")];
    s.plugins = vec![
        plugin("base_a", "plugin", false),
        plugin("mcp_a", "plugin", false),
        plugin("extra_a", "plugin", false),
        plugin("plugin_a", "plugin", false),
    ];

    assert_eq!(
        listing(s)?,
        pairs(&[
            ("base_a", "base"),
            ("mcp_a", "mcp"),
            ("extra_a", "extra"),
            ("plugin_a", "plugin"),
        ])
    );
    Ok(())
}

#[test]
fn disabled_tools_are_removed_from_every_source() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("base_a", "base"), tool("base_b", "base")];
    s.mcp = vec![tool("mcp_a", "mcp")];
    s.disabled = vec!["base_a".to_owned(), "mcp_a".to_owned()];

    assert_eq!(listing(s)?, pairs(&[("base_b", "base")]));
    Ok(())
}

#[test]
fn denied_tools_are_removed_after_plugins_are_added() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("base_a", "base")];
    s.plugins = vec![plugin("plugin_a", "plugin", false)];
    s.denied = vec!["plugin_a".to_owned(), "base_a".to_owned()];

    assert_eq!(listing(s)?, Vec::<(String, String)>::new());
    Ok(())
}

#[test]
fn disabled_name_is_removed_even_when_a_plugin_supplied_it() -> Result<(), FactoryError> {
    let mut s = sources();
    s.plugins = vec![plugin("plugin_a", "plugin", true)];
    s.disabled = vec!["plugin_a".to_owned()];

    let assembled = assemble(s)?;
    assert!(assembled.tools.is_empty());
    assert!(assembled.background_disabled.is_empty());
    Ok(())
}

#[test]
fn background_plugin_is_flagged_only_when_background_tools_are_off() -> Result<(), FactoryError> {
    let mut off = sources();
    off.plugins = vec![plugin("bg", "plugin", true), plugin("fg", "plugin", false)];
    let off = assemble(off)?;
    assert_eq!(off.background_disabled, BTreeSet::from(["bg".to_owned()]));

    let mut on = sources();
    on.background_tools_enabled = true;
    on.plugins = vec![plugin("bg", "plugin", true)];
    assert!(assemble(on)?.background_disabled.is_empty());
    Ok(())
}

#[test]
fn skipped_background_plugin_is_not_flagged() -> Result<(), FactoryError> {
    let mut s = sources();
    s.base = vec![tool("bg", "base")];
    s.plugins = vec![plugin("bg", "plugin", true)];

    assert!(assemble(s)?.background_disabled.is_empty());
    Ok(())
}

#[test]
fn assembled_names_register_without_duplicates() -> Result<(), Box<dyn Error>> {
    let mut s = sources();
    s.base = vec![tool("a", "base"), tool("b", "base")];
    s.builtin = vec![tool("a", "builtin")];
    s.mcp = vec![tool("b", "mcp")];
    s.extra = vec![tool("a", "extra"), tool("c", "extra")];

    let assembled = assemble(s)?;
    assert!(Registry::new(assembled.tools).is_ok());
    Ok(())
}

/// Tools from the original's captured request for one provider.
fn vector_tools(capture: &str, schema_key: &str) -> Result<Vec<(Value, String)>, Box<dyn Error>> {
    capture
        .lines()
        .map(|line| {
            let value: Value = serde_json::from_str(line)?;
            let schema = value[schema_key].clone();
            let name = value["name"]
                .as_str()
                .ok_or("vector has no name")?
                .to_owned();
            Ok((schema, name))
        })
        .collect()
}

fn assemble_dynamic(capture: &str, schema_key: &str) -> Result<Vec<Tool>, Box<dyn Error>> {
    let mut base = Vec::new();
    let mut inbox = None;
    for line in capture.lines() {
        let value: Value = serde_json::from_str(line)?;
        let name = value["name"].as_str().ok_or("vector has no name")?;
        let tool = Tool {
            name: name.to_owned(),
            description: value["description"].as_str().unwrap_or_default().to_owned(),
            input_schema: value[schema_key].clone(),
            handler: Box::new(Stub),
        };
        if name == "notification_inbox" {
            inbox = Some(tool);
        } else {
            base.push(tool);
        }
    }
    let mut s = sources();
    s.base = base;
    s.notification_inbox = inbox;
    Ok(assemble(s)?.tools)
}

#[test]
fn responses_turn_matches_original_names_and_schema_bytes() -> Result<(), Box<dyn Error>> {
    let expected = vector_tools(RESPONSES, "parameters")?;
    let assembled = assemble_dynamic(RESPONSES, "parameters")?;

    let names: Vec<&str> = assembled.iter().map(|t| t.name.as_str()).collect();
    let expected_names: Vec<&str> = expected.iter().map(|(_, n)| n.as_str()).collect();
    assert_eq!(names, expected_names);
    for (tool, (schema, _)) in assembled.iter().zip(&expected) {
        assert_eq!(
            serde_json::to_string(&tool.input_schema)?,
            serde_json::to_string(schema)?,
            "schema bytes of {}",
            tool.name
        );
    }
    Ok(())
}

#[test]
fn anthropic_turn_matches_original_names_and_schema_bytes() -> Result<(), Box<dyn Error>> {
    let expected = vector_tools(ANTHROPIC, "input_schema")?;
    let assembled = assemble_dynamic(ANTHROPIC, "input_schema")?;

    let names: Vec<&str> = assembled.iter().map(|t| t.name.as_str()).collect();
    let expected_names: Vec<&str> = expected.iter().map(|(_, n)| n.as_str()).collect();
    assert_eq!(names, expected_names);
    for (tool, (schema, _)) in assembled.iter().zip(&expected) {
        assert_eq!(
            serde_json::to_string(&tool.input_schema)?,
            serde_json::to_string(schema)?,
            "schema bytes of {}",
            tool.name
        );
    }
    Ok(())
}

fn names_of(sources: DynToolSources) -> Result<Vec<String>, FactoryError> {
    Ok(assemble(sources)?
        .tools
        .into_iter()
        .map(|tool| tool.name)
        .collect())
}

#[test]
fn extra_and_plugin_tools_named_as_object_prototype_members_are_omitted() -> Result<(), FactoryError>
{
    let names = names_of(DynToolSources {
        base: vec![tool("read", "r")],
        extra: vec![tool("constructor", "x"), tool("toString", "x")],
        plugins: vec![plugin("hasOwnProperty", "x", false)],
        ..sources()
    })?;
    assert_eq!(names, vec!["read"]);
    Ok(())
}

#[test]
fn base_tool_named_constructor_is_an_own_property_and_is_kept() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![tool("constructor", "own")],
        ..sources()
    })?;
    assert_eq!(names, vec!["constructor"]);
    Ok(())
}

#[test]
fn integer_like_names_enumerate_first_ascending_then_insertion_order() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![
            tool("b", "b"),
            tool("10", "t"),
            tool("2", "t"),
            tool("a", "a"),
        ],
        ..sources()
    })?;
    assert_eq!(names, vec!["2", "10", "b", "a"]);
    Ok(())
}

#[test]
fn non_canonical_numeric_names_are_not_array_indices() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![tool("01", "x"), tool("1", "x"), tool("-1", "x")],
        ..sources()
    })?;
    assert_eq!(names, vec!["1", "01", "-1"]);
    Ok(())
}

#[test]
fn base_proto_tool_creates_no_own_key_and_keeps_other_base_tools() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![tool("__proto__", "x"), tool("read", "r")],
        ..sources()
    })?;
    assert_eq!(names, vec!["read"]);
    Ok(())
}

#[test]
fn base_proto_tool_makes_tool_instance_keys_visible_to_extra_and_plugins()
-> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![tool("__proto__", "x"), tool("read", "r")],
        extra: vec![
            tool("description", "x"),
            tool("execute", "x"),
            tool("inputSchema", "x"),
            tool("id", "x"),
            tool("write", "x"),
        ],
        plugins: vec![plugin("mcp", "x", false), plugin("grep", "x", false)],
        ..sources()
    })?;
    assert_eq!(names, vec!["read", "write", "grep"]);
    Ok(())
}

#[test]
fn extra_and_plugin_proto_tools_are_skipped_and_set_no_prototype() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![tool("read", "r")],
        extra: vec![tool("__proto__", "x"), tool("description", "x")],
        plugins: vec![
            plugin("__proto__", "x", false),
            plugin("execute", "x", false),
        ],
        ..sources()
    })?;
    assert_eq!(names, vec!["read", "description", "execute"]);
    Ok(())
}

#[test]
fn disabled_proto_name_is_a_no_op_for_own_tools_and_prototype() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![
            tool("__proto__", "x"),
            tool("read", "r"),
            tool("write", "w"),
        ],
        disabled: vec!["__proto__".to_owned(), "write".to_owned()],
        extra: vec![tool("description", "x")],
        ..sources()
    })?;
    assert_eq!(names, vec!["read"]);
    Ok(())
}

#[test]
fn disabled_prototype_name_removes_nothing_it_does_not_own() -> Result<(), FactoryError> {
    let names = names_of(DynToolSources {
        base: vec![tool("read", "r")],
        disabled: vec!["constructor".to_owned()],
        ..sources()
    })?;
    assert_eq!(names, vec!["read"]);
    Ok(())
}
