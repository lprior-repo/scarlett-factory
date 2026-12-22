use std::collections::BTreeSet;

use crate::turn::FactoryError;
use crate::turn::turn_tools::Tool;

pub const PROVIDER_WEB_SEARCH: &str = "web_search";

pub enum WebSearch {
    Absent,
    Configured(Vec<Tool>),
    ProviderRoute(Tool),
}

pub struct PluginTool {
    pub tool: Tool,
    pub background: bool,
}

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
    pub denied: Vec<String>,
}

pub struct DynTools {
    pub tools: Vec<Tool>,
    pub background_disabled: BTreeSet<String>,
}

#[derive(Default)]
struct Tools(Vec<Tool>);

impl Tools {
    fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|tool| tool.name == name)
    }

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

    if tools.0.iter().any(|tool| tool.name.is_empty()) {
        return Err(FactoryError::new("tool name must not be empty"));
    }

    Ok(DynTools {
        tools: tools.0,
        background_disabled,
    })
}
