//! Rust port of the non-streaming agent-turn pure logic in `@mastra/factory`:
//! model packs and stored model selection, routed model defaults, reply
//! credential stamping, session org seeding, memory-setting hydration and
//! default-model hydration.
//!
//! Provider HTTP, the tool loop and tenant credential storage sit behind traits
//! in their modules; see `MAP.md`.

use std::fmt;

pub mod agent_catalog;
pub mod approval_park;
pub mod controller_chat;
pub mod controller_rows;
pub mod controller_title;
pub mod controller_turn;
pub mod credential_policy;
pub mod default_model;
pub mod generate;
mod http_endpoint;
pub mod http_provider;
pub(crate) mod http_transport;
pub mod memory_settings;
pub mod message_store;
pub mod messages_provider;
pub mod model_packs;
pub mod ports;
pub mod provider;
pub mod provider_ids;
pub mod reply_credential;
pub mod reply_source;
pub mod request;
pub(crate) mod retry;
<<<<<<< HEAD
pub mod responses_continuation;
=======
>>>>>>> origin/main
pub mod responses_stream;
pub mod responses_tool_loop;
pub mod responses_tool_projection;
pub mod responses_wire;
pub mod rig_boundary;
pub mod rig_http;
pub mod routed_model_defaults;
pub mod sandbox_tool_runner;
pub mod step_observer;
pub mod suspension_mirror;
pub mod text_token_estimate;
pub mod thread_history;
pub mod tool_call;
pub mod turn_loop;
pub mod turn_messages;
pub mod turn_registry;
<<<<<<< HEAD
pub mod turn_task_tools;
=======
>>>>>>> origin/main
pub mod turn_tools;
pub mod turn_wire;

pub use http_endpoint::ResolvedEndpoint;

/// An error a dependency reports, or a refusal the original throws.
/// The message is the JavaScript error text, preserved verbatim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactoryError(pub String);

impl FactoryError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for FactoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FactoryError {}
