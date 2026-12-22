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
        .map(|value| trim_js(value))
        .filter(|value| !value.is_empty());
    let requested = match env_groups {
        Some(value) if is_off(value) => return None,
        Some(value) if is_all(value) => GroupRequest::All,
        Some(value) => GroupRequest::Names(
            value
                .split(',')
                .map(trim_js)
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
        Some(workers) if trim_js(workers) == "false" => Service::Api,
        Some(_) => Service::Worker,
    }
}

pub fn js_number(text: &str) -> f64 {
    let trimmed = trim_js(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return parse_radix(digits, radix);
        }
    }
    match trimmed {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if is_decimal_literal(trimmed) => trimmed.parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn parse_radix(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value = 0.0_f64;
    for ch in digits.chars() {
        match ch.to_digit(radix) {
            Some(digit) => value = value * f64::from(radix) + f64::from(digit),
            None => return f64::NAN,
        }
    }
    value
}

fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut mantissa_digits = i - int_start;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        mantissa_digits += i - frac_start;
    }
    if mantissa_digits == 0 {
        return false;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == bytes.len()
}

fn trim_js(text: &str) -> &str {
    text.trim_matches(|ch| {
        matches!(
            ch,
            '\u{0009}'..='\u{000d}'
                | ' '
                | '\u{00a0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200a}'
                | '\u{2028}'..='\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
        )
    })
}
