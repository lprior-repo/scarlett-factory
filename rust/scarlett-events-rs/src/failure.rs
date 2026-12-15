#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureClass {
    ContractAmbiguous,
    ContractWrong,
    ModelCapability,
    MissingContext,
    FlakyTest,
    EnvFailure,
    MergeConflict,
    WrongRoute,
    ReviewDisagreement,
    HypothesisRefuted,
}

impl FailureClass {
    pub const ALL: [FailureClass; 10] = [
        FailureClass::ContractAmbiguous,
        FailureClass::ContractWrong,
        FailureClass::ModelCapability,
        FailureClass::MissingContext,
        FailureClass::FlakyTest,
        FailureClass::EnvFailure,
        FailureClass::MergeConflict,
        FailureClass::WrongRoute,
        FailureClass::ReviewDisagreement,
        FailureClass::HypothesisRefuted,
    ];

    pub fn code(self) -> &'static str {
        match self {
            FailureClass::ContractAmbiguous => "contract_ambiguous",
            FailureClass::ContractWrong => "contract_wrong",
            FailureClass::ModelCapability => "model_capability",
            FailureClass::MissingContext => "missing_context",
            FailureClass::FlakyTest => "flaky_test",
            FailureClass::EnvFailure => "env_failure",
            FailureClass::MergeConflict => "merge_conflict",
            FailureClass::WrongRoute => "wrong_route",
            FailureClass::ReviewDisagreement => "review_disagreement",
            FailureClass::HypothesisRefuted => "hypothesis_refuted",
        }
    }

    pub fn from_code(code: &str) -> Option<FailureClass> {
        FailureClass::ALL
            .into_iter()
            .find(|class| class.code() == code)
    }
}
