use crate::sandbox::rust_gate::identifier;
use scarlett_types::Domain;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::num::NonZeroU64;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    pub domain: Domain,
    #[serde(default)]
    pub properties: Vec<String>,
    #[serde(default)]
    pub critical: Vec<Critical>,
    #[serde(default)]
    pub fuzz_targets: Vec<String>,
    #[serde(default)]
    pub benchmarks: Vec<Budget>,
}

impl Default for Policy {
    fn default() -> Self {
        Self { domain: Domain::Core, properties: Vec::new(), critical: Vec::new(),
            fuzz_targets: Vec::new(), benchmarks: Vec::new() }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Critical {
    pub function: String,
    pub harness: String,
    pub unwind: u16,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Budget {
    pub clause: String,
    pub target: String,
    pub p50_ns: NonZeroU64,
    pub p99_ns: NonZeroU64,
    pub baseline_p50_ns: NonZeroU64,
    pub baseline_p99_ns: NonZeroU64,
    pub allocations: u64,
}

impl Policy {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.properties.len() > 32 || self.critical.len() > 16
            || self.fuzz_targets.len() > 8 || self.benchmarks.len() > 16 {
            return Err("Rust gate exceeds its target limit".into());
        }
        let mut seen = BTreeSet::new();
        for (kind, name) in self.properties.iter().map(|s| ("property", s))
            .chain(self.critical.iter().flat_map(|c| [("function", &c.function), ("harness", &c.harness)]))
            .chain(self.fuzz_targets.iter().map(|s| ("fuzz", s)))
            .chain(self.benchmarks.iter().map(|b| ("clause", &b.clause))) {
            if identifier(name).is_err() || !seen.insert((kind, name)) {
                return Err(format!("invalid or duplicate Rust gate {kind}"));
            }
        }
        if self.critical.iter().any(|c| !(1..=1024).contains(&c.unwind))
            || self.benchmarks.iter().any(|b| identifier(&b.target).is_err() || b.target.len() > 64
                || b.p50_ns > b.p99_ns || b.baseline_p50_ns > b.baseline_p99_ns) {
            return Err("invalid Rust verification bound or performance budget".into());
        }
        Ok(())
    }
}
