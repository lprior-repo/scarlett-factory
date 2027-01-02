use serde::{Deserialize, Serialize};

use super::Domain;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RustQualityGoals {
    pub domain: Domain,
    pub key_results: Vec<RustQualityResult>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct RustQualityResult {
    pub metric: String,
    pub target: String,
}

impl RustQualityGoals {
    pub fn for_domain(domain: Domain) -> Self {
        let mut key_results = vec![result("Specification coverage", "100% of clauses have passing tests")];
        if domain != Domain::Incubation {
            key_results.extend([
                result("Property tests", "100% pass; at least 1,000 cases per property in CI"),
                result("Changed-code mutation score", "At least 90% caught"),
                result("Fuzzing", "No new crashes; 60 seconds per target per PR and 1 hour nightly"),
                result("Unsafe code", "Clean under Miri; every unsafe block has a safety note"),
                result("Critical functions", "Every marked function has a proof harness"),
                result("Lint warnings", "Zero"),
            ]);
        }
        if matches!(domain, Domain::Core | Domain::Platform) {
            key_results.extend([
                result("Latency", "p50 and p99 within their budgets; at most 2% above baseline"),
                result("Hot-path allocations", "Within each clause's allocation budget"),
                result("Library panic lints", "Zero unwrap, expect or explicit panic violations"),
                result("Dependencies", "Zero denied dependencies and known vulnerabilities"),
                result("Code per proven clause", "Downward trend"),
            ]);
        }
        if domain == Domain::Platform {
            key_results.push(result("Public Rust API", "Zero unplanned breaking changes"));
        }
        Self { domain, key_results }
    }
}

fn result(metric: &str, target: &str) -> RustQualityResult {
    RustQualityResult { metric: metric.to_owned(), target: target.to_owned() }
}
