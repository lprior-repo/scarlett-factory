use std::collections::{BTreeMap, BTreeSet};

pub const METRIC_GROUPS: [&str; 6] = [
    "process", "postgres", "redis", "sandbox", "session", "intake",
];
pub const DEFAULT_INTERVAL_MS: f64 = 60_000.0;
pub const MIN_INTERVAL_MS: f64 = 15_000.0;
pub const MAX_INTERVAL_MS: f64 = 2_147_483_647.0;
pub const DEFAULT_MAX_PER_MINUTE: f64 = 500.0;

#[derive(Clone, Debug, PartialEq)]
pub enum GroupRequest {
    All,
    Names(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MetricsOption {
    pub groups: Option<GroupRequest>,
    pub interval_ms: Option<f64>,
    pub max_records_per_minute: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetricsConfig {
    pub groups: BTreeSet<String>,
    pub interval_ms: f64,
    pub max_per_minute: f64,
    pub unknown_groups: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    All,
    Api,
    Worker,
}

impl Service {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Api => "api",
            Self::Worker => "worker",
        }
    }
}

pub fn resolve_metrics_config(
    option: &MetricsOption,
    env: &BTreeMap<String, String>,
) -> Option<MetricsConfig> {
    let env_groups = env
        .get("FACTORY_METRICS")
        .map(|value| crate::memory::js::js_trim(value))
        .filter(|value| !value.is_empty());
    let requested = match env_groups {
        Some(value) if is_off(value) => return None,
        Some(value) if is_all(value) => GroupRequest::All,
        Some(value) => GroupRequest::Names(
            value
                .split(',')
                .map(crate::memory::js::js_trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
        ),
        None => option.groups.clone()?,
    };
    let (groups, unknown_groups) = parse_groups(&requested);
    if groups.is_empty() && unknown_groups.is_empty() {
        return None;
    }
    let interval_text = env
        .get("FACTORY_METRICS_INTERVAL_MS")
        .filter(|v| !v.is_empty());
    let interval = match interval_text {
        Some(text) => js_number(text),
        None => option.interval_ms.unwrap_or(f64::NAN),
    };
    let budget_text = env
        .get("FACTORY_METRICS_MAX_PER_MIN")
        .filter(|v| !v.is_empty());
    let budget = match budget_text {
        Some(text) => js_number(text),
        None => option.max_records_per_minute.unwrap_or(f64::NAN),
    };
    Some(MetricsConfig {
        groups,
        interval_ms: if interval.is_finite() && interval > 0.0 {
            interval.clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS)
        } else {
            DEFAULT_INTERVAL_MS
        },
        max_per_minute: if budget.is_finite() && budget.fract() == 0.0 && budget > 0.0 {
            budget
        } else {
            DEFAULT_MAX_PER_MINUTE
        },
        unknown_groups,
    })
}

fn is_off(value: &str) -> bool {
    ["0", "false", "no", "off"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
}

fn is_all(value: &str) -> bool {
    ["all", "1", "true", "yes"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
}

fn parse_groups(request: &GroupRequest) -> (BTreeSet<String>, Vec<String>) {
    match request {
        GroupRequest::All => (
            METRIC_GROUPS.iter().map(|g| (*g).to_owned()).collect(),
            Vec::new(),
        ),
        GroupRequest::Names(names) => {
            let mut groups = BTreeSet::new();
            let mut unknown = Vec::new();
            for name in names {
                if METRIC_GROUPS.contains(&name.as_str()) {
                    groups.insert(name.clone());
                } else {
                    unknown.push(name.clone());
                }
            }
            (groups, unknown)
        }
    }
}

pub fn metrics_service(env: &BTreeMap<String, String>) -> Service {
    match env.get("SCARLETT_WORKERS") {
        None => Service::All,
        Some(workers) if crate::memory::js::js_trim(workers) == "false" => Service::Api,
        Some(_) => Service::Worker,
    }
}

pub fn js_number(text: &str) -> f64 {
    crate::memory::js::to_number(text)
}
