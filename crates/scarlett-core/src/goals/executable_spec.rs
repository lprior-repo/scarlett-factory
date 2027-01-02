use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutableSpec {
    pub kind: SpecKind,
    pub package: String,
    pub target: String,
    pub threshold: SpecThreshold,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecKind {
    PropertyTest,
    ReferenceImplementation,
    RecordedInputs,
    Simulation,
    Benchmark,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "comparison", content = "value", rename_all = "snake_case")]
pub enum SpecThreshold {
    Pass,
    AtMost(f64),
    AtLeast(f64),
}

impl ExecutableSpec {
    pub(super) fn is_valid(&self) -> bool {
        fn identifier(value: &str) -> bool {
            !value.is_empty() && value.len() <= 256 && value.bytes().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b':')
            })
        }
        identifier(&self.package) && identifier(&self.target) && match self.threshold {
            SpecThreshold::Pass => self.kind != SpecKind::Benchmark,
            SpecThreshold::AtMost(value) | SpecThreshold::AtLeast(value) => {
                self.kind == SpecKind::Benchmark && value.is_finite() && value >= 0.0
            }
        }
    }

    pub fn accepts(&self, passed: bool, measurement: Option<f64>) -> bool {
        if !self.is_valid() || !passed {
            return false;
        }
        match self.threshold {
            SpecThreshold::Pass => true,
            SpecThreshold::AtMost(limit) => measurement.is_some_and(|value| value.is_finite() && value >= 0.0 && value <= limit),
            SpecThreshold::AtLeast(limit) => measurement.is_some_and(|value| value.is_finite() && value >= 0.0 && value >= limit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goals::{GoalsError, GoalsFile};
    use serde_json::json;

    #[test]
    fn configured_spec_checks_benchmark_measurement_and_validates_kind() -> Result<(), Box<dyn std::error::Error>> {
        let mut document = json!({"objectives": [{"id":"delivery", "factory_project_id":"p", "title":"Delivery", "since":"2026-12-24T00:00:00Z", "domain":"core", "key_results":[{"id":"speed", "metric":"run_success", "target_percent":90, "executable_spec":{"kind":"benchmark", "package":"engine", "target":"latency", "threshold":{"comparison":"at_most", "value":10.0}}}]}]});
        let file = GoalsFile::parse(document.to_string().as_bytes())?;
        let spec = file.objectives[0].key_results[0].executable_spec.as_ref().ok_or("missing benchmark")?;
        assert!(spec.accepts(true, Some(10.0)));
        assert!(!spec.accepts(true, Some(10.1)));
        assert!(!spec.accepts(false, Some(1.0)));
        assert!(!spec.accepts(true, None));
        document["objectives"][0]["key_results"][0]["executable_spec"]["kind"] = json!("property_test");
        assert!(matches!(GoalsFile::parse(document.to_string().as_bytes()), Err(GoalsError::InvalidExecutableSpec(_))));
        let check = &mut document["objectives"][0]["key_results"][0]["executable_spec"];
        check["kind"] = json!("simulation");
        check["threshold"] = json!({"comparison":"pass"});
        let file = GoalsFile::parse(document.to_string().as_bytes())?;
        let simulation = file.objectives[0].key_results[0].executable_spec.as_ref().ok_or("missing simulation")?;
        assert!(simulation.accepts(true, None));
        assert!(!simulation.accepts(false, None));
        Ok(())
    }
}
