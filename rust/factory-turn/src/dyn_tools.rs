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
//! Object keys follow the JS object model: `name in tools` is also true for the
//! `Object.prototype` names (`constructor`, `toString`, ...), so extra and plugin
//! tools under those names are omitted, and the returned list enumerates
//! array-index names first in ascending order, as `Object.entries` would. A
//! `__proto__` write sets the prototype instead of an own key: no tool is listed,
//! and the own keys of a `Tool` instance become `in`-visible for later names.
//! Tool names here are plain strings.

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

/// Names `in` finds on every plain object through `Object.prototype`.
const OBJECT_PROTOTYPE_NAMES: &[&str] = &[
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// Own keys the original `Tool` constructor assigns to each tool instance. Once a
/// `__proto__` write has made a tool the prototype, `in` finds these. `execute`
/// is assigned for every tool that has a handler, which every tool here has.
const TOOL_INSTANCE_KEYS: &[&str] = &[
    "id",
    "title",
    "description",
    "inputSchema",
    "outputSchema",
    "suspendSchema",
    "resumeSchema",
    "requestContextSchema",
    "renderOnly",
    "mastra",
    "requireApproval",
    "beforeApproval",
    "strict",
    "outputValidation",
    "providerOptions",
    "toModelOutput",
    "transform",
    "inputExamples",
    "mcp",
    "mcpMetadata",
    "background",
    "onInputStart",
    "onInputDelta",
    "onInputAvailable",
    "onOutput",
    "execute",
];

/// JS object state of the turn's tools: own tools in insertion order, and whether
/// a `__proto__` write replaced the prototype.
#[derive(Default)]
struct Tools {
    list: Vec<Tool>,
    /// `tools["__proto__"] = tool` with an object value replaces the prototype and
    /// creates no own key. A tool value is always an object, so the write is never ignored.
    prototype_replaced: bool,
}

impl Tools {
    /// JS `name in tools`: an own tool, an `Object.prototype` name, or, once the
    /// prototype was replaced, a key of the new prototype (a `Tool` instance).
    fn contains(&self, name: &str) -> bool {
        OBJECT_PROTOTYPE_NAMES.contains(&name)
            || (self.prototype_replaced && TOOL_INSTANCE_KEYS.contains(&name))
            || self.own(name)
    }

    fn own(&self, name: &str) -> bool {
        self.list.iter().any(|tool| tool.name == name)
    }

    /// `tools[name] = tool`: replaces the own tool of the same name in place, or
    /// appends it. A `__proto__` name sets the prototype instead.
    fn set(&mut self, tool: Tool) {
        if tool.name == "__proto__" {
            self.prototype_replaced = true;
        } else if let Some(slot) = self.list.iter_mut().find(|slot| slot.name == tool.name) {
            *slot = tool;
        } else {
            self.list.push(tool);
        }
    }

    /// `if (!(name in tools)) tools[name] = tool`.
    fn set_if_absent(&mut self, tool: Tool) {
        if !self.contains(&tool.name) {
            self.list.push(tool);
        }
    }

    /// `delete tools[name]`: removes the own tool only.
    fn delete(&mut self, name: &str) {
        self.list.retain(|tool| tool.name != name);
    }
}

/// The array index a JS object enumerates a canonical integer-like key under.
fn array_index(name: &str) -> Option<u64> {
    let digits = name.as_bytes();
    if digits.is_empty()
        || !digits.iter().all(u8::is_ascii_digit)
        || (digits[0] == b'0' && digits.len() > 1)
    {
        return None;
    }
    name.parse::<u64>()
        .ok()
        .filter(|index| *index <= 4_294_967_294)
}

/// Orders tools the way `Object.entries` enumerates them: array indices ascending
/// first, then the other names in insertion order.
fn js_key_order(tools: Vec<Tool>) -> Vec<Tool> {
    let (mut indexed, named): (Vec<Tool>, Vec<Tool>) = tools
        .into_iter()
        .partition(|tool| array_index(&tool.name).is_some());
    indexed.sort_by_key(|tool| array_index(&tool.name));
    indexed.extend(named);
    indexed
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
        tools.list.push(plugin.tool);
    }

    for name in disabled.iter().chain(&denied) {
        tools.delete(name);
    }
    background_disabled.retain(|name| tools.own(name));

    Ok(DynTools {
        tools: js_key_order(tools.list),
        background_disabled,
    })
}
