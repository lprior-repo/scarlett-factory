use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceBudget {
    pub latency_ns: NonZeroU64,
    pub peak_memory_bytes: NonZeroU64,
    pub binary_size_bytes: NonZeroU64,
}
