//! The dynamic tools of a turn: the original `createDynamicTools` assembly
//! (`@mastra/code-sdk`, `agents/tools.js`). The tool values and their
//! handlers come from their owning ports; this module decides which tools the
//! turn offers, under what name, and in what order.
//!
//! Single ordering, applied step by step to one list keyed by tool name. A
//! name written again keeps its first position and takes the new value, as a
//! JS object key does; a name removed is gone.
//!
//! 1. `base`: request_access and the five workflow-management tools.
//! 2. `builtin`: written over base; a shared name takes the builtin tool.
//! 3. `notification_inbox`, when storage is present: written over the above.
//! 4. Web search, one of:
//!    - `Configured`: written after MCP (step 5) and skipped for any name MCP
//!      also provides, so MCP wins a shared name;
//!    - `ProviderRoute`: written before MCP, so MCP wins a shared name;
//!    - `Absent`: nothing.
//! 5. `mcp`: written over the above.
//! 6. `extra`: each tool added only when its name is not yet present.
//! 7. `plugins`: each added only when its name is not yet present, with its
//!    background setting configured.
//! 8. `disabled` names removed, then `denied` names (permission policy
//!    `deny`) removed. Removal reaches every earlier step.
//!
//! Not reproduced: JS object keys that look like integers enumerate first in
//! ascending order, and `name in tools` is also true for inherited properties
//! such as `constructor`. Tool names here are plain strings in registration
//! order.

use std::collections::BTreeSet;

use crate::FactoryError;
use crate::turn_tools::Tool;

/// The name the provider web-search route tool is registered under.
pub const PROVIDER_WEB_SEARCH: &str = "web_search";

/// The web search tools of a turn, as the original resolves them.
pub enum WebSearch {
    /// No configured web tools and no provider route.
    Absent,
    /// Configured web tools replace the provider route.
    Configured(Vec<Tool>),
    /// The model's provider web-search route tool, named `web_search`.
    ProviderRoute(Tool),
}

/// A plugin tool before its background setting is configured.
pub struct PluginTool {
    pub tool: Tool,
    /// The tool declares background execution (the original's `tool.background`).
    pub background: bool,
}

/// Everything `createDynamicTools` reads, with each source already resolved.
/// Optional or falsy extras are omitted by the caller.
pub struct DynToolSources {
    pub base: Vec<Tool>,
    pub builtin: Vec<Tool>,
    pub notification_inbox: Option<Tool>,
    pub web_search: WebSearch,
    pub mcp: Vec<Tool>,
    pub extra: Vec<Tool>,
    pub plugins: Vec<PluginTool>,
    pub background_tools_enabled: bool,
    pub disabled: Vec<String>,
    /// Names whose permission rule is `deny`.
    pub denied: Vec<String>,
}

/// The assembled turn tools in order, and the plugin tools whose background
/// execution `configurePluginTool` turned off.
pub struct DynTools {
    pub tools: Vec<Tool>,
    pub background_disabled: BTreeSet<String>,
}

/// Insertion-ordered tools keyed by name. Linear lookup: a turn holds tens of
/// tools, and each step writes a handful.
#[derive(Default)]
struct Tools(Vec<Tool>);

impl Tools {
    fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|tool| tool.name == name)
    }

    /// Replaces the tool of the same name in place, or appends it.
    fn set(&mut self, tool: Tool) {
        if let Some(slot) = self.0.iter_mut().find(|slot| slot.name == tool.name) {
            *slot = tool;
        } else {
            self.0.push(tool);
        }
    }

    fn set_if_absent(&mut self, tool: Tool) {
        if !self.contains(&tool.name) {
            self.0.push(tool);
        }
    }

    fn delete(&mut self, name: &str) {
        self.0.retain(|tool| tool.name != name);
    }
}

/// Assembles the turn's dynamic tools in the single documented order.
pub fn assemble(sources: DynToolSources) -> Result<DynTools, FactoryError> {
    let DynToolSources {
        base,
        builtin,
        notification_inbox,
        web_search,
        mcp,
        extra,
        plugins,
        background_tools_enabled,
        disabled,
        denied,
    } = sources;

    let mut tools = Tools::default();
    for tool in base.into_iter().chain(builtin) {
        tools.set(tool);
    }
    if let Some(tool) = notification_inbox {
        tools.set(tool);
    }
    match web_search {
        WebSearch::Absent => {
            for tool in mcp {
                tools.set(tool);
            }
        }
        WebSearch::ProviderRoute(route) => {
            if route.name != PROVIDER_WEB_SEARCH {
                return Err(FactoryError::new(format!(
                    "provider web search route must be named {PROVIDER_WEB_SEARCH}, got {}",
                    route.name
                )));
            }
            tools.set(route);
            for tool in mcp {
                tools.set(tool);
            }
        }
        WebSearch::Configured(web) => {
            let mcp_names: BTreeSet<String> = mcp.iter().map(|tool| tool.name.clone()).collect();
            for tool in mcp {
                tools.set(tool);
            }
            for tool in web {
                if !mcp_names.contains(&tool.name) {
                    tools.set(tool);
                }
            }
        }
    }

    for tool in extra {
        tools.set_if_absent(tool);
    }

    let mut background_disabled = BTreeSet::new();
    for plugin in plugins {
        if tools.contains(&plugin.tool.name) {
            continue;
        }
        if plugin.background && !background_tools_enabled {
            background_disabled.insert(plugin.tool.name.clone());
        }
        tools.0.push(plugin.tool);
    }

    for name in disabled.iter().chain(&denied) {
        tools.delete(name);
    }
    background_disabled.retain(|name| tools.contains(name));

    Ok(DynTools {
        tools: tools.0,
        background_disabled,
    })
}
