//! Port of Factory's Slack channel integration (`integrations/slack/**` in the
//! original `@mastra/factory` package): event normalization, thread/session
//! association, announcements, tool settings, and account-link routes.
//! Capture method and the not-ported list: rust/MAP.md ("factory-slack").

pub mod announce;
pub mod association;
pub mod channel_session;
pub mod channel_start;
pub mod channels_config;
pub mod connect;
pub mod event;
pub mod integration_config;
pub mod internal_thread;
pub mod js;
pub mod links;
pub mod owner_context;
pub mod run_error_card;
pub mod run_error_description;
pub mod signature;
pub mod slack_channel;
pub mod slack_dispatch;
pub mod slack_routing;
pub mod slack_threads;
pub mod subagent_model;
pub mod tool_settings;
pub mod voice_clips;
pub mod voice_transcribe;
