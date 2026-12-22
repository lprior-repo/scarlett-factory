//! Port of `rust/tools/smoke-provider-registry.py`: smoke-tests the
//! file-configured processor and tool provider read routes against the
//! checked-in provider registry fixture. The first processor and first tool
//! provider drive the expected route bodies (list items, detail payloads,
//! toolkit/tool/schema/auth-status/usage/connections/health reads); an
//! unknown provider ID must 404 on every detail route. Every check asserts
//! the exact HTTP status and, when the registry provides a non-null body,
//! an exact deep JSON equality.

use std::fmt::Write as _;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::client::Client;

const DEFAULT_PORT: u16 = 4112;
const DEFAULT_TIMEOUT_SECS: f64 = 4.0;
/// Default registry location relative to the crate manifest directory
/// (`rust/tools/native-smoke` -> `rust/tools/fixtures`), matching the Python
/// script's `Path(__file__).parent / "fixtures" / "provider-registry.json"`.
const DEFAULT_REGISTRY_PATH: &str = "../fixtures/provider-registry.json";
const REGISTRY_ENV: &str = "SCARLETT_PROVIDER_REGISTRY";
const UNKNOWN_ID: &str = "__smoke_unknown_provider__";
const PROCESSOR_FIELD: &str = "processorProviders";
const TOOL_FIELD: &str = "toolProviders";
const DEFAULT_AUTH_ID: &str = "sample-auth";
const DEFAULT_CONNECTION_ID: &str = "sample-connection";
const DEFAULT_TOOL_SLUG: &str = "echo";
const SAMPLE_TOOLKIT: &str = "sample";

struct Options {
    port: u16,
    timeout: Duration,
    registry: String,
}

struct Registry {
    processors: Map<String, Value>,
    tools: Map<String, Value>,
}

struct Check {
    path: String,
    status: u16,
    body: Option<Value>,
}

enum Outcome {
    Passed,
    Failed,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let options = parse_args(args)?;
    let registry = load_registry(&options.registry)?;
    let checks = build_checks(&registry)?;
    let client = Client::new(options.port, options.timeout)?;
    let mut successes = 0usize;
    let mut failures = 0usize;
    for check in &checks {
        match run_check(&client, check) {
            Outcome::Passed => successes += 1,
            Outcome::Failed => failures += 1,
        }
    }
    println!(
        "Provider registry smoke: {successes}/{} passed; {failures} failed",
        checks.len()
    );
    if failures == 0 {
        Ok(())
    } else {
        Err(format!("{failures} provider registry checks failed"))
    }
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        port: DEFAULT_PORT,
        timeout: Duration::from_secs_f64(DEFAULT_TIMEOUT_SECS),
        registry: String::new(),
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--port=") {
            options.port = parse_port(value)?;
        } else if arg == "--port" {
            index += 1;
            options.port = parse_port(value_at(args, index, "--port")?)?;
        } else if let Some(value) = arg.strip_prefix("--timeout=") {
            options.timeout = parse_timeout(value)?;
        } else if arg == "--timeout" {
            index += 1;
            options.timeout = parse_timeout(value_at(args, index, "--timeout")?)?;
        } else if let Some(value) = arg.strip_prefix("--registry=") {
            options.registry = value.to_owned();
        } else if arg == "--registry" {
            index += 1;
            options.registry = value_at(args, index, "--registry")?.to_owned();
        } else {
            return Err(format!("unrecognized argument: {arg}"));
        }
        index += 1;
    }
    if options.registry.is_empty() {
        options.registry = resolve_registry();
    }
    Ok(options)
}

/// Precedence mirrors the Python script: `--registry`, then
/// `SCARLETT_PROVIDER_REGISTRY`, then the repo-relative fixture default.
fn resolve_registry() -> String {
    // Python's argparse default is `os.environ.get(ENV, fixture_path)`, so an
    // empty env var is used verbatim and fails at registry load.
    if let Ok(value) = std::env::var(REGISTRY_ENV) {
        return value;
    }
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.join(DEFAULT_REGISTRY_PATH).display().to_string()
}

fn value_at<'a>(args: &'a [String], index: usize, name: &str) -> Result<&'a str, String> {
    args.get(index)
        .map(String::as_str)
        .ok_or_else(|| format!("{name} requires a value"))
}

fn parse_port(text: &str) -> Result<u16, String> {
    let port: u16 = text
        .parse()
        .map_err(|_| format!("--port must be between 1 and 65535, got {text}"))?;
    if port == 0 {
        return Err(format!("--port must be between 1 and 65535, got {text}"));
    }
    Ok(port)
}

fn parse_timeout(text: &str) -> Result<Duration, String> {
    let seconds: f64 = text
        .parse()
        .map_err(|_| format!("invalid timeout: {text}"))?;
    if seconds.is_nan() || seconds < 0.0 {
        return Err(format!("invalid timeout: {text}"));
    }
    Ok(Duration::from_secs_f64(seconds))
}

fn load_registry(path: &str) -> Result<Registry, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("invalid provider registry: could not read {path}: {error}"))?;
    parse_registry(&text)
}

fn parse_registry(text: &str) -> Result<Registry, String> {
    let registry: Value = serde_json::from_str(text)
        .map_err(|error| format!("invalid provider registry: {error}"))?;
    let root = registry
        .as_object()
        .ok_or("invalid provider registry: registry root must be a JSON object")?;
    let processors = provider_map(root, PROCESSOR_FIELD)?;
    let tools = provider_map(root, TOOL_FIELD)?;
    if processors.is_empty() || tools.is_empty() {
        return Err(
            "registry must contain at least one processor and one tool provider".to_owned(),
        );
    }
    Ok(Registry { processors, tools })
}

fn registry_field_error(name: &str) -> String {
    format!("invalid provider registry: registry field {name} must be an object map")
}

fn provider_map(root: &Map<String, Value>, name: &str) -> Result<Map<String, Value>, String> {
    let value = root.get(name).ok_or_else(|| registry_field_error(name))?;
    let map = value
        .as_object()
        .ok_or_else(|| registry_field_error(name))?;
    for (provider_id, definition) in map {
        if provider_id.is_empty() || !definition.is_object() {
            return Err(format!(
                "invalid provider registry: registry field {name} must map nonempty IDs to objects"
            ));
        }
    }
    Ok(map.clone())
}

fn build_checks(registry: &Registry) -> Result<Vec<Check>, String> {
    // The smoke probes the first configured provider in file order.
    let processor_id = first_provider_id(&registry.processors, "processor")?;
    let tool_id = first_provider_id(&registry.tools, "tool")?;
    let processor = registry
        .processors
        .get(&processor_id)
        .ok_or("provider registry lost the selected processor")?;
    let tool = registry
        .tools
        .get(&tool_id)
        .ok_or("provider registry lost the selected tool provider")?;
    let mut checks = processor_checks(processor, &processor_id)?;
    checks.extend(tool_checks(tool, &tool_id)?);
    checks.extend(unknown_checks());
    Ok(checks)
}

fn processor_checks(processor: &Value, processor_id: &str) -> Result<Vec<Check>, String> {
    let processor_detail = provider_detail(processor, &["availablePhases", "configSchema"])?;
    let processor_list_item = provider_detail(processor, &["availablePhases"])?;
    Ok(vec![
        Check {
            path: "/api/processor-providers".to_owned(),
            status: 200,
            body: Some(json!({"providers": [processor_list_item]})),
        },
        Check {
            path: format!("/api/processor-providers/{}", percent_encode(processor_id)),
            status: 200,
            body: Some(processor_detail),
        },
    ])
}

fn tool_checks(tool: &Value, tool_id: &str) -> Result<Vec<Check>, String> {
    let tool_info = provider_detail(tool, &["displayName", "capabilities"])?;
    let tool_prefix = format!("/api/tool-providers/{}", percent_encode(tool_id));
    let auth_id = first_key(tool.get("authStatus"), DEFAULT_AUTH_ID, "authStatus")?;
    let connection_id = first_key(tool.get("usage"), DEFAULT_CONNECTION_ID, "usage")?;
    let known_slug = known_slug(tool);
    Ok(vec![
        Check {
            path: "/api/tool-providers".to_owned(),
            status: 200,
            body: Some(json!({"providers": [tool_info]})),
        },
        Check {
            path: format!("{tool_prefix}/toolkits"),
            status: 200,
            body: registry_value(tool, "toolkits"),
        },
        Check {
            path: format!("{tool_prefix}/tools"),
            status: 200,
            body: registry_value(tool, "tools"),
        },
        Check {
            path: format!("{tool_prefix}/tools/{}/schema", percent_encode(known_slug)),
            status: 200,
            body: nested_value(tool, "schemas", known_slug),
        },
        Check {
            path: format!("{tool_prefix}/auth-status/{}", percent_encode(&auth_id)),
            status: 200,
            body: Some(json!({
                "status": tool.get("authStatus").and_then(|auth| auth.get(&auth_id))
            })),
        },
        Check {
            path: format!(
                "{tool_prefix}/connections/{}/usage",
                percent_encode(&connection_id)
            ),
            status: 200,
            body: nested_value(tool, "usage", &connection_id),
        },
        Check {
            path: format!("{tool_prefix}/connections?toolkit={SAMPLE_TOOLKIT}"),
            status: 200,
            body: nested_value(tool, "connections", SAMPLE_TOOLKIT),
        },
        Check {
            path: format!("{tool_prefix}/connection-fields?toolkit={SAMPLE_TOOLKIT}"),
            status: 200,
            body: registry_value(tool, "connection-fields"),
        },
        Check {
            path: format!("{tool_prefix}/health"),
            status: 200,
            body: registry_value(tool, "health"),
        },
    ])
}

fn unknown_checks() -> Vec<Check> {
    let unknown_prefix = format!("/api/tool-providers/{UNKNOWN_ID}");
    vec![
        Check {
            path: format!("/api/processor-providers/{UNKNOWN_ID}"),
            status: 404,
            body: None,
        },
        Check {
            path: format!("{unknown_prefix}/toolkits"),
            status: 404,
            body: None,
        },
        Check {
            path: format!("{unknown_prefix}/tools"),
            status: 404,
            body: None,
        },
        Check {
            path: format!("{unknown_prefix}/tools/unknown/schema"),
            status: 404,
            body: None,
        },
        Check {
            path: format!("{unknown_prefix}/auth-status/unknown"),
            status: 404,
            body: None,
        },
        Check {
            path: format!("{unknown_prefix}/connections/unknown/usage"),
            status: 404,
            body: None,
        },
        Check {
            path: format!("{unknown_prefix}/health"),
            status: 404,
            body: None,
        },
    ]
}

fn first_provider_id(map: &Map<String, Value>, kind: &str) -> Result<String, String> {
    map.keys()
        .next()
        .cloned()
        .ok_or_else(|| format!("registry must contain at least one {kind} provider"))
}

fn first_key(value: Option<&Value>, fallback: &str, name: &str) -> Result<String, String> {
    match value {
        None => Ok(fallback.to_owned()),
        Some(value) => {
            let map = value
                .as_object()
                .ok_or_else(|| format!("registry field {name} must be an object map"))?;
            map.keys()
                .next()
                .cloned()
                .ok_or_else(|| format!("registry field {name} must not be empty"))
        }
    }
}

/// Mirrors `tool.get("tools", {}).get("data", [{}])[0].get("id", "echo")`;
/// a malformed `tools.data` falls back to the default slug instead of raising.
fn known_slug(tool: &Value) -> &str {
    tool.get("tools")
        .and_then(|tools| tools.get("data"))
        .and_then(Value::as_array)
        .and_then(|data| data.first())
        .and_then(|first| first.get("id"))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TOOL_SLUG)
}

/// Copies `provider["info"]` (default `{}`) and merges the listed provider
/// keys over it, matching the Python `dict(...).update({k: v for k in ...})`.
fn provider_detail(provider: &Value, extra_keys: &[&str]) -> Result<Value, String> {
    let mut detail = match provider.get("info") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Err("registry provider info must be an object".to_owned()),
    };
    for key in extra_keys {
        if let Some(value) = provider.get(*key) {
            detail.insert((*key).to_owned(), value.clone());
        }
    }
    Ok(json!(detail))
}

/// `tool.get(key)`, dropping nulls so the check degrades to status-only,
/// matching Python's `expected_body is not None` gate.
fn registry_value(provider: &Value, key: &str) -> Option<Value> {
    provider.get(key).filter(|value| !value.is_null()).cloned()
}

fn nested_value(provider: &Value, outer: &str, inner: &str) -> Option<Value> {
    provider
        .get(outer)
        .and_then(|map| map.get(inner))
        .filter(|value| !value.is_null())
        .cloned()
}

/// `urllib.parse.quote(value, safe='')`: percent-encode everything outside
/// the unreserved set, uppercase hex.
fn percent_encode(input: &str) -> String {
    let mut encoded = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                encoded.push(char::from(*byte));
            }
            byte => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

fn run_check(client: &Client, check: &Check) -> Outcome {
    match client.get(&check.path) {
        Err(error) => {
            println!("FAIL {}: request failed ({error})", check.path);
            Outcome::Failed
        }
        Ok(response) if response.status != check.status => {
            println!(
                "FAIL {}: expected HTTP {}, got {}",
                check.path, check.status, response.status
            );
            Outcome::Failed
        }
        Ok(response) => {
            let matched = match &check.body {
                None => true,
                Some(expected) => {
                    serde_json::from_slice::<Value>(&response.body)
                        .ok()
                        .as_ref()
                        == Some(expected)
                }
            };
            if matched {
                Outcome::Passed
            } else {
                println!(
                    "FAIL {}: response did not match configured registry entry",
                    check.path
                );
                Outcome::Failed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_registry_probes_first_configured_ids_not_alphabetical_ids() -> Result<(), String> {
        let registry = parse_registry(
            r#"{"processorProviders":{"z-first":{},"a-second":{}},
                "toolProviders":{"z-tool":{"authStatus":{"z-auth":{},"a-auth":{}},
                                           "usage":{"z-conn":{},"a-conn":{}}},"a-tool":{}}}"#,
        )?;
        let checks = build_checks(&registry)?;
        [
            "/api/processor-providers/z-first",
            "/api/tool-providers/z-tool/auth-status/z-auth",
            "/api/tool-providers/z-tool/connections/z-conn/usage",
        ]
        .into_iter()
        .for_each(|path| {
            assert!(
                checks.iter().any(|check| check.path == path),
                "missing {path}"
            )
        });
        Ok(())
    }
}
