use std::collections::BTreeMap;

use dioxus::prelude::*;

mod api;
mod common;
mod mcp_extras;
mod mcp_list;
mod mcp_model;
mod mcp_server;
mod processors;
mod tools;

pub use api::{ClientError, HttpTransport, McpToolExecution, ProcessorExecution, RequestSpec, StudioClient, TaskFilters, Transport};
pub use common::ScreenContext;
pub use mcp_list::McpsScreen;
pub use mcp_server::McpServerScreen;
pub use processors::{ProcessorScreen, ProcessorsScreen};
pub use tools::ToolsScreen;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Screen {
    Tools,
    Processors,
    Processor,
    Mcps,
    McpServer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScreenRoute {
    pub screen: Screen,
    pub path: &'static str,
    pub query: &'static [&'static str],
}

pub const ROUTES: [ScreenRoute; 5] = [
    ScreenRoute { screen: Screen::Tools, path: "/tools", query: &["tool"] },
    ScreenRoute { screen: Screen::Processors, path: "/processors", query: &[] },
    ScreenRoute { screen: Screen::Processor, path: "/processors/:processor_id", query: &[] },
    ScreenRoute { screen: Screen::Mcps, path: "/mcps", query: &[] },
    ScreenRoute { screen: Screen::McpServer, path: "/mcps/:server_id", query: &["tool", "task", "event", "status", "surface", "client"] },
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RouteParams {
    pub processor_id: Option<String>,
    pub server_id: Option<String>,
    pub query: BTreeMap<String, String>,
}

impl RouteParams {
    pub fn first(&self, key: &str) -> Option<String> {
        self.query.get(key).cloned()
    }
}

pub fn render(screen: Screen, context: ScreenContext, params: RouteParams) -> Element {
    match screen {
        Screen::Tools => rsx! { ToolsScreen { context, tool: params.first("tool") } },
        Screen::Processors => rsx! { ProcessorsScreen { context } },
        Screen::Processor => rsx! { ProcessorScreen { context, processor_id: params.processor_id.unwrap_or_default() } },
        Screen::Mcps => rsx! { McpsScreen { context } },
        Screen::McpServer => rsx! { McpServerScreen { context, server_id: params.server_id.unwrap_or_default() } },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_in_scope_routes_are_registered_once() {
        assert_eq!(ROUTES.len(), 5);
        let paths = ROUTES.iter().map(|route| route.path).collect::<Vec<_>>();
        assert_eq!(paths, ["/tools", "/processors", "/processors/:processor_id", "/mcps", "/mcps/:server_id"]);
        assert_eq!(ROUTES[0].query, &["tool"]);
        assert_eq!(ROUTES[4].query, &["tool", "task", "event", "status", "surface", "client"]);
    }
}
