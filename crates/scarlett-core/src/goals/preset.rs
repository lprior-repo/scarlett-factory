use serde::{Deserialize, Serialize};

use super::Domain;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VariantMode { DefaultOn, WhenUncertain, Rarely }

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPolicy { SampleMid, EveryMid, SmartOnRisk, SmartOnInterface }

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GatePolicy { ContractBuild, FullCi, NoRegression, ApiCompatibility }

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPolicy { Cheap, CheapOrMid, CheapWithEscalation, Mid }

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopPreset {
    pub gate: GatePolicy,
    pub variants: VariantMode,
    pub review: ReviewPolicy,
    pub route: StartPolicy,
}

impl LoopPreset {
    pub const fn for_domain(domain: Domain) -> Self {
        let (gate, variants, review, route) = match domain {
            Domain::Incubation => (GatePolicy::ContractBuild, VariantMode::DefaultOn, ReviewPolicy::SampleMid, StartPolicy::Cheap),
            Domain::Transformation => (GatePolicy::FullCi, VariantMode::WhenUncertain, ReviewPolicy::EveryMid, StartPolicy::CheapOrMid),
            Domain::Core => (GatePolicy::NoRegression, VariantMode::Rarely, ReviewPolicy::SmartOnRisk, StartPolicy::CheapWithEscalation),
            Domain::Platform => (GatePolicy::ApiCompatibility, VariantMode::Rarely, ReviewPolicy::SmartOnInterface, StartPolicy::Mid),
        };
        Self { gate, variants, review, route }
    }

    pub fn variants_allowed(self, uncertain: bool) -> bool {
        self.variants == VariantMode::DefaultOn || uncertain
    }

    pub fn example(domain: Domain) -> &'static str {
        match domain {
            Domain::Incubation => "New prototypes and algorithm experiments",
            Domain::Transformation => "Features approaching release",
            Domain::Core => "Shipped Rust crates and services",
            Domain::Platform => "Shared crates, CI, tooling and Scarlett",
        }
    }

    pub fn gates(self) -> &'static str {
        match self.gate {
            GatePolicy::ContractBuild => "Contract tests and build",
            GatePolicy::FullCi => "Contract tests, build and full moon ci",
            GatePolicy::NoRegression => "Contract tests, build, full moon ci and no outcome regression",
            GatePolicy::ApiCompatibility => "Contract tests, build, full moon ci and API compatibility",
        }
    }

    pub fn reviewers(self) -> &'static str {
        match self.review {
            ReviewPolicy::SampleMid => "Mid on a sample",
            ReviewPolicy::EveryMid => "Mid on every bead",
            ReviewPolicy::SmartOnRisk => "Mid on every bead; smart on risky diffs",
            ReviewPolicy::SmartOnInterface => "Mid on every bead; smart on interface changes",
        }
    }

    pub fn variant_label(self) -> &'static str {
        match self.variants {
            VariantMode::DefaultOn => "Default on",
            VariantMode::WhenUncertain => "When uncertain",
            VariantMode::Rarely => "Rarely; requires explicit uncertainty",
        }
    }

    pub fn starting_route(self) -> &'static str {
        match self.route {
            StartPolicy::Cheap => "Cheap",
            StartPolicy::CheapOrMid => "Cheap or mid",
            StartPolicy::CheapWithEscalation => "Cheap with escalation",
            StartPolicy::Mid => "Mid",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotion_changes_variant_admission_and_review_requirements() {
        let prototype = LoopPreset::for_domain(Domain::Incubation);
        let launch = LoopPreset::for_domain(Domain::Transformation);
        let shipped = LoopPreset::for_domain(Domain::Core);
        let shared = LoopPreset::for_domain(Domain::Platform);
        assert!(prototype.variants_allowed(false));
        assert!(!launch.variants_allowed(false));
        assert!(launch.variants_allowed(true));
        assert_eq!(launch.gate, GatePolicy::FullCi);
        assert_eq!(shipped.gate, GatePolicy::NoRegression);
        assert_eq!(shipped.review, ReviewPolicy::SmartOnRisk);
        assert_eq!(shared.gate, GatePolicy::ApiCompatibility);
        assert_eq!(shared.review, ReviewPolicy::SmartOnInterface);
        assert_eq!(shared.route, StartPolicy::Mid);
    }
}
