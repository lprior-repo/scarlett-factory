//! Port of Factory's Slack channel integration (`integrations/slack/**` in the
//! original `@mastra/factory` package): event normalization, thread/session
//! association, announcements, tool settings, and account-link routes.
//! Capture method and the not-ported list: rust/MAP.md ("factory-slack").

pub mod association;
pub mod event;
pub mod js;
