use scarlett_types::Domain;
use serde::{Deserialize, Serialize};

mod candidates;
pub use candidates::{
    CandidatePlan, MAX_PLANNING_CAPACITY, PlanningCandidate, select_candidates,
};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningInputs {
    pub strategy: String,
    pub budget: PlanningBudget,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningBudget {
    pub agent_micro_usd: u64,
    pub hosting_micro_usd: u64,
    pub inference_micro_usd: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningCycle {
    Weekly,
    Monthly,
}

impl PlanningCycle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Weekly => "Weekly",
            Self::Monthly => "Monthly",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanningTargets {
    pub cycle: PlanningCycle,
    pub planned_share_min_percent: u8,
    pub planned_share_max_percent: u8,
    pub feature_percent: u8,
    pub defect_percent: u8,
    pub risk_percent: u8,
    pub debt_percent: u8,
}

impl PlanningTargets {
    pub fn valid(self) -> bool {
        self.planned_share_min_percent <= self.planned_share_max_percent
            && self.planned_share_max_percent <= 100
            && u16::from(self.feature_percent) + u16::from(self.defect_percent)
                + u16::from(self.risk_percent) + u16::from(self.debt_percent) == 100
    }

    pub fn for_domain(domain: Domain) -> Self {
        use PlanningCycle::{Monthly, Weekly};
        let (cycle, [min, max], [feature, defect, risk, debt]) = match domain {
            Domain::Incubation => (Weekly, [40, 60], [80, 10, 0, 10]),
            Domain::Transformation => (Monthly, [60, 75], [60, 20, 5, 15]),
            Domain::Core => (Monthly, [70, 85], [45, 25, 10, 20]),
            Domain::Platform => (Monthly, [70, 85], [30, 20, 15, 35]),
        };
        Self {
            cycle,
            planned_share_min_percent: min,
            planned_share_max_percent: max,
            feature_percent: feature,
            defect_percent: defect,
            risk_percent: risk,
            debt_percent: debt,
        }
    }
}
