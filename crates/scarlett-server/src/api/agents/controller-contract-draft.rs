use scarlett_core::contract_clauses::{ClauseContract, ContractState};
use serde::{Deserialize, Serialize};

#[path = "verification-plan.rs"]
mod verification_plan;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ContractDraft {
    pub contract: ClauseContract,
    pub acceptance_test: String,
    pub types: String,
    pub invariants: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification: Option<verification_plan::VerificationPlan>,
}

impl ContractDraft {
    pub fn parse(input: &str) -> Result<Self, String> {
        let draft: Self = serde_json::from_str(input).map_err(|_| "invalid contract JSON")?;
        draft.contract.validate()?;
        if draft.contract.state != ContractState::Draft {
            return Err("contract must be a draft".into());
        }
        for content in [&draft.acceptance_test, &draft.types, &draft.invariants] {
            if content.trim().is_empty() || content.len() > 262_144 {
                return Err("contract files must be nonempty and no larger than 256 KiB".into());
            }
        }
        scarlett_runtime::pg::clause_contracts::validate_test_matrix(
            draft.acceptance_test.as_bytes(), draft.contract.clauses.len(),
        )?;
        syn::parse_file(&draft.types).map_err(|_| "contract types must be valid Rust")?;
        if let Some(plan) = &draft.verification {
            plan.validate(draft.contract.clauses.len())?;
        }
        Ok(draft)
    }
}
