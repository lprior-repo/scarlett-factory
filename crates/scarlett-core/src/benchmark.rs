use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    Maintenance,
    Feature,
    Defect,
    Performance,
    Verification,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    pub version: String,
    pub tools: String,
    pub hardware: String,
    pub energy_accounting: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audit {
    pub local_compute_microusd: Option<u64>,
    pub escaped_defects: Option<u32>,
    pub rollbacks: Option<u32>,
    pub intervention_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arm {
    pub environment: Environment,
    pub audit: Audit,
    pub accepted: Vec<String>,
    pub weight: u64,
    pub manual: usize,
    pub autonomous: usize,
    pub unknown_origin: usize,
    pub unresolved: usize,
    pub unresolved_costs: usize,
    pub settled_provider_microusd: u64,
    pub compute_microusd: Option<u64>,
    pub elapsed_hours: f64,
    pub outcomes_per_dollar: Option<f64>,
    pub integrations_per_hour: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Comparison {
    Indeterminate { reason: String },
    Measured { productivity_ratio: f64, quality_preserved: bool, speedup: Option<f64> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub trial_id: String,
    pub mode: String,
    pub start: String,
    pub end: String,
    pub mix: BTreeMap<WorkKind, usize>,
    pub conventional: Arm,
    pub release: Arm,
    pub candidate: Arm,
    pub versus_conventional: Comparison,
    pub versus_release: Comparison,
    #[serde(default)]
    pub research: Option<Research>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reports {
    pub benchmarks: Vec<Report>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Research {
    pub order: u8,
    pub workload: String,
    pub constraint: String,
    pub evidence: BTreeMap<String, String>,
    pub disposition: String,
    pub rationale: String,
}
