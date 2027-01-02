use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerAction {
    RepairClause,
    ReconsiderOutcome,
    RequestBudgetApproval,
    OpenContractDecision,
    ShrinkOrChangeApproach,
    SwitchVerificationStrategy,
    RetryAnotherLane,
    PromoteAndReturn,
    StopAreaForRegression,
    RevertOrFixWithinBudget,
    ProposeRule,
    SupplyContext,
    RebaseCandidate,
    SeekIndependentReview,
    Escalate,
    InspectFailure,
}

impl ControllerAction {
    pub fn for_failure(class: crate::failure::FailureClass) -> Self {
        use crate::failure::FailureClass as Failure;
        match class {
            Failure::ContractAmbiguous | Failure::ContractWrong => Self::OpenContractDecision,
            Failure::ModelCapability => Self::RepairClause,
            Failure::MissingContext => Self::SupplyContext,
            Failure::FlakyTest => Self::SwitchVerificationStrategy,
            Failure::EnvFailure | Failure::WrongRoute => Self::RetryAnotherLane,
            Failure::MergeConflict => Self::RebaseCandidate,
            Failure::ReviewDisagreement => Self::SeekIndependentReview,
            Failure::HypothesisRefuted => Self::ReconsiderOutcome,
        }
    }

    pub fn instruction(self) -> &'static str {
        match self {
            Self::RepairClause => "Repair the failing clause and rerun the regression test",
            Self::ReconsiderOutcome => "Revisit the hypothesis and request a spec amendment",
            Self::RequestBudgetApproval => "Needs owner: approve a budget revision before retrying",
            Self::OpenContractDecision => "Needs owner: settle the open contract decision",
            Self::ShrinkOrChangeApproach => "Stop retries and split the work or change approach",
            Self::SwitchVerificationStrategy => "Switch verifier strategy; do not waive mandatory checks",
            Self::RetryAnotherLane => "Check the environment and retry on another lane",
            Self::PromoteAndReturn => "Return the clause, retain the regression and replenish the holdout",
            Self::StopAreaForRegression => "Stop integration in this area until a regression test covers the defect",
            Self::RevertOrFixWithinBudget => "Revert or repair within the performance budget",
            Self::ProposeRule => "Propose a deterministic rule for the repeated intervention",
            Self::SupplyContext => "Supply the missing context before retrying",
            Self::RebaseCandidate => "Rebase on the current branch and verify again",
            Self::SeekIndependentReview => "Request an independent review",
            Self::Escalate => "Escalate the evidence to the owner",
            Self::InspectFailure => "Inspect the unclassified failure before choosing a repair",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityAction {
    pub run_id: String,
    pub work_item_id: String,
    pub cause: String,
    pub action: ControllerAction,
    pub clause: Option<String>,
    pub cost_usd: Option<f64>,
    pub terminal: bool,
    pub first_signal_ms: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClauseEvidence {
    pub task: String,
    pub clause: String,
    pub level: Option<scarlett_types::EvidenceLevel>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityReport {
    #[serde(default)]
    pub priority: Vec<crate::contracts::quality_priority::PriorityActivity>,
    pub actions: Vec<QualityAction>,
    pub evidence: Vec<ClauseEvidence>,
    pub repeated_interventions: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::ControllerAction as Action;
    use crate::failure::FailureClass;

    #[test]
    fn environment_faults_do_not_request_product_repairs() -> Result<(), serde_json::Error> {
        assert_eq!(Action::for_failure(FailureClass::EnvFailure), Action::RetryAnotherLane);
        assert_eq!(Action::for_failure(FailureClass::ContractAmbiguous), Action::OpenContractDecision);
        assert_eq!(Action::for_failure(FailureClass::FlakyTest), Action::SwitchVerificationStrategy);
        for class in FailureClass::ALL {
            let action = Action::for_failure(class);
            assert_ne!(action, Action::InspectFailure);
            assert_eq!(serde_json::from_slice::<Action>(&serde_json::to_vec(&action)?)?, action);
        }
        Ok(())
    }
}
