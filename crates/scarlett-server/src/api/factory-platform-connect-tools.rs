use super::{HashMap, LazyLock, Map, PlatformConfig, Value, collation, json, trimmed_env};
use std::borrow::Cow;
use std::collections::BTreeMap;

#[path = "factory-platform-connect-mcp.rs"]
mod mcp;

type Providers = HashMap<&'static str, BTreeMap<&'static str, &'static str>>;
static PROVIDERS: LazyLock<Option<Providers>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../assets/factory-platform-connect-registry.json"
    ))
    .ok()
});
const INVALID: &str = "Platform returned an unexpected connection list shape";
const TOO_LARGE: &str = "Platform tool catalogue exceeds the supported size";
const MAX_CONNECTIONS: usize = 512;
const MAX_TOOLS: usize = 8192;

fn groups(listed: &Value) -> Result<BTreeMap<&str, Vec<&str>>, &'static str> {
    let rows = listed["connections"].as_array().ok_or(INVALID)?;
    if rows.len() > MAX_CONNECTIONS {
        return Err(TOO_LARGE);
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in rows {
        let provider = row["integrationId"].as_str().ok_or(INVALID)?;
        let id = row["id"].as_str().ok_or(INVALID)?;
        let status = row["status"].as_str().ok_or(INVALID)?;
        if status != "active"
            || !row["resourceId"].is_null()
            || matches!(provider, "github" | "gitlab" | "gitlab-self-hosted")
        {
            continue;
        }
        if provider.len() > 128 || id.len() > 512 || provider.is_empty() || id.is_empty() {
            return Err(INVALID);
        }
        groups.entry(provider).or_default().push(id);
    }
    Ok(groups)
}

fn pin(provider: &str) -> Option<String> {
    let normalized: String = provider
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    trimmed_env(&format!("MASTRA_{normalized}_CONNECTION_ID"))
}

fn metadata(name: &str, description: Option<&str>, multi: Option<&str>) -> Value {
    let description = match (description, multi) {
        (Some(text), Some(_)) => Some(Cow::Owned(format!(
            "{text}\n\nThis provider has multiple connections; pass connection_name to pick one."
        ))),
        (None, Some(id)) => Some(Cow::Owned(format!(
            "Requires connection_name; call {id}__list_connections to discover valid names."
        ))),
        (Some(text), None) => Some(Cow::Borrowed(text)),
        (None, None) => None,
    };
    let mut tool = json!({"name":name,"description":description.as_deref().map(str::trim).filter(|text| !text.is_empty()),"requiresApproval":false});
    let lower = name.to_ascii_lowercase();
    if lower.contains("delete") || lower.contains("archive") {
        tool["excluded"] = json!("destructive");
    }
    tool
}

pub(super) async fn list(
    config: &PlatformConfig,
    listed: &Value,
    catalog: &HashMap<&str, &Map<String, Value>>,
) -> Result<Vec<Value>, &'static str> {
    let providers = PROVIDERS
        .as_ref()
        .ok_or("Cannot load the Connect provider catalogue")?;
    let order = collation().ok_or("Cannot sort the Connect tool list")?;
    let mut result = Vec::new();
    for (provider, mut ids) in groups(listed)? {
        if let Some(pin) = pin(provider) {
            ids.retain(|id| *id == pin);
            if ids.is_empty() {
                continue;
            }
        }
        let multiple = (ids.len() > 1).then_some(provider);
        if catalog
            .get(provider)
            .is_some_and(|entry| entry.get("capabilities").is_some_and(|v| v["mcp"] == true))
        {
            let Some(tools) = mcp::discover(config, provider, &ids).await else {
                continue;
            };
            for (name, description) in tools {
                if !name.starts_with("github_") && !name.starts_with("gitlab_") {
                    result.push(metadata(&name, description.as_deref(), multiple));
                }
            }
        } else if let Some(tools) = providers.get(provider) {
            for (name, description) in tools {
                result.push(metadata(name, Some(description), multiple));
            }
        } else {
            continue;
        }
        if multiple.is_some() {
            let name = format!("{provider}__list_connections");
            let description = format!(
                "List the available connections for the {provider} provider. Use the returned 'name' values as connection_name on other {provider} tools."
            );
            result.push(metadata(&name, Some(&description), None));
        }
        if result.len() > MAX_TOOLS {
            return Err(TOO_LARGE);
        }
    }
    result.sort_by(|a, b| {
        order.compare(
            a["name"].as_str().unwrap_or_default(),
            b["name"].as_str().unwrap_or_default(),
        )
    });
    if result
        .windows(2)
        .any(|pair| pair[0]["name"] == pair[1]["name"])
    {
        return Err("Duplicate tool key across Connect providers");
    }
    Ok(result)
}
