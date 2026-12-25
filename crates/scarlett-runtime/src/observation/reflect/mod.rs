pub mod activation;
pub mod config;

use crate::pg::om_lifecycle::OmClock;
use sqlx::PgPool;

pub struct Effects<'a> {
    pub pool: &'a PgPool,
    pub clock: &'a dyn OmClock,
    pub new_id: &'a (dyn Fn() -> String + Sync),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Threshold,
    ProviderChange,
    Ttl,
    Manual,
}
