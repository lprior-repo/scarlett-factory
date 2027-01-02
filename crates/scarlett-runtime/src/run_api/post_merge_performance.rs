use scarlett_core::goals::PerformanceBudget;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Measurements {
    latency_ns: u64,
    peak_memory_bytes: u64,
    binary_size_bytes: u64,
}

impl Measurements {
    pub(super) fn from_output(stdout: &str) -> Option<Self> {
        let mut values = stdout.lines().filter_map(|line| line.strip_prefix("performance: "));
        let evidence = serde_json::from_str::<Self>(values.next()?).ok()?;
        (values.next().is_none() && evidence.latency_ns > 0 && evidence.peak_memory_bytes > 0
            && evidence.binary_size_bytes > 0).then_some(evidence)
    }

    pub(super) fn meets(self, budget: PerformanceBudget) -> bool {
        self.latency_ns <= budget.latency_ns.get()
            && self.peak_memory_bytes <= budget.peak_memory_bytes.get()
            && self.binary_size_bytes <= budget.binary_size_bytes.get()
    }
}
