use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerAction {
    RepairClause,
    ReconsiderOutcome,
    RequestBudgetApproval,
}
