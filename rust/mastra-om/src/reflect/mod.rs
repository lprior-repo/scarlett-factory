pub mod activation;
pub mod config;
use std::fmt::Display;

use mastra_memory::om::reflector_ladder::ModelReply;
use mastra_pg::om_lifecycle::OmClock;
use sqlx::PgPool;

pub struct Effects<'a> {
    pub pool: &'a PgPool,
    pub clock: &'a dyn OmClock,
    pub new_id: &'a (dyn Fn() -> String + Sync),
}

pub trait ReflectorModel: Sync {
    type Error: Display + Send;

    fn complete(
        &self,
        prompt: &str,
    ) -> impl Future<Output = Result<ModelReply, Self::Error>> + Send;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Threshold,
    ProviderChange,
    Ttl,
    Manual,
}
