//! Reflection cycle types shared by the observe side. Port of `ObservationalMemory.maybeReflect`
//! and `reflect` in `@mastra/memory` (`dist/src-CHDmfrJu.js`).

pub mod activation;
pub mod config;
use std::fmt::Display;

use mastra_memory::om::reflector_ladder::ModelReply;
use mastra_pg::om_lifecycle::OmClock;
use sqlx::PgPool;

/// Injected effects. `clock` replaces `Date.now()` and `new_id` replaces `crypto.randomUUID()`,
/// so every row write and marker is deterministic under replay.
pub struct Effects<'a> {
    pub pool: &'a PgPool,
    pub clock: &'a dyn OmClock,
    pub new_id: &'a (dyn Fn() -> String + Sync),
}

/// The reflector model. The caller supplies the implementation (agent, Rig client, or a scripted
/// fixture in replays).
pub trait ReflectorModel: Sync {
    type Error: Display + Send;

    fn complete(
        &self,
        prompt: &str,
    ) -> impl Future<Output = Result<ModelReply, Self::Error>> + Send;
}

/// What activated a reflection. Mirrors the dist's `activationTriggeredBy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Threshold,
    ProviderChange,
    Ttl,
    Manual,
}
