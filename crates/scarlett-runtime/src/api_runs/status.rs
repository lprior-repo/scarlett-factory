use super::ApiRunError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureReason {
    WorkflowError,
    Cancelled,
    Terminated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunStatus {
    Running,
    WaitingBudget,
    Succeeded,
    Failed(FailureReason),
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed(_))
    }
}

#[derive(Clone, Copy)]
enum FlowStatus {
    Running,
    WaitingBudget,
    Success,
    Failed,
    Cancelled,
    Halted,
}

const FLOW_STATUSES: [(&str, FlowStatus); 6] = [
    ("running", FlowStatus::Running),
    ("waiting-budget", FlowStatus::WaitingBudget),
    ("success", FlowStatus::Success),
    ("failed", FlowStatus::Failed),
    ("cancelled", FlowStatus::Cancelled),
    ("halted", FlowStatus::Halted),
];

fn map(status: FlowStatus) -> RunStatus {
    match status {
        FlowStatus::Running => RunStatus::Running,
        FlowStatus::WaitingBudget => RunStatus::WaitingBudget,
        FlowStatus::Success => RunStatus::Succeeded,
        FlowStatus::Failed => RunStatus::Failed(FailureReason::WorkflowError),
        FlowStatus::Cancelled => RunStatus::Failed(FailureReason::Cancelled),
        FlowStatus::Halted => RunStatus::Failed(FailureReason::Terminated),
    }
}

pub(crate) fn from_flow(text: &str) -> Result<RunStatus, ApiRunError> {
    FLOW_STATUSES
        .iter()
        .find(|(name, _)| *name == text)
        .map(|(_, status)| map(*status))
        .ok_or_else(|| ApiRunError::Database(format!("unknown flow status {text}")))
}
