mod actions;
mod client;
mod entities;
mod information;
mod instructions;
mod integrations;
mod mcp;
mod mcp_form;
mod memory;
mod memory_page;
mod model;
mod picker;
#[cfg(test)]
pub(crate) use picker::PromptPickerView;
mod probe;
mod routes;
mod rule_builder;
mod rules;
mod schema;
mod section;
mod session;
mod shared_prompt;
mod shell;
mod skills;
#[cfg(test)]
mod tests;
mod tools;
mod variables;
mod versions;
mod widgets;

pub(crate) use routes::{CreateAgent, EditAgent};
