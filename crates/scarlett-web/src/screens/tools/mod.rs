mod api;
mod common;
mod integrations;
mod mcp_extras;
mod mcp_list;
mod mcp_model;
mod mcp_server;
mod processors;
mod tools;
#[cfg(test)]
mod page_tests;

pub use api::StudioClient;
pub use common::{Capabilities, Navigation, ScreenContext};
pub use integrations::IntegrationsScreen;
pub use mcp_list::McpsScreen;
pub use mcp_server::McpServerScreen;
pub use processors::{ProcessorScreen, ProcessorsScreen};
pub use tools::ToolsScreen;

pub fn encode_segment(value: &str) -> String {
    api::encode(value)
}
