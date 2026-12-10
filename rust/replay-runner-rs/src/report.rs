use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ReplayError;
use crate::plan::ReplayPlan;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    StartServer,
    WaitReady,
    PrepareSession,
    PostIntake,
    ReadSse,
    AssertToolCallEvent,
    AssertApprovalDecisionEvent,
    AssertDurableRow,
    RestartServer,
    WaitReadyAfterRestart,
    AssertRowAfterRestart,
    ReadSseUntilApproval,
    PostApproval,
    ReadSseToEnd,
    ReadApiBeforeRestart,
    AssertReadAfterRestart,
}

pub const ALL_STEPS: &[StepKind] = &[
    StepKind::StartServer,
    StepKind::WaitReady,
    StepKind::PostIntake,
    StepKind::ReadSse,
    StepKind::AssertToolCallEvent,
    StepKind::AssertApprovalDecisionEvent,
    StepKind::AssertDurableRow,
    StepKind::RestartServer,
    StepKind::WaitReadyAfterRestart,
    StepKind::AssertRowAfterRestart,
];

impl StepKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            StepKind::StartServer => "start_server",
            StepKind::WaitReady => "wait_ready",
            StepKind::PrepareSession => "prepare_session",
            StepKind::PostIntake => "post_intake",
            StepKind::ReadSse => "read_sse",
            StepKind::AssertToolCallEvent => "assert_tool_call_event",
            StepKind::AssertApprovalDecisionEvent => "assert_approval_decision_event",
            StepKind::AssertDurableRow => "assert_durable_row",
            StepKind::RestartServer => "restart_server",
            StepKind::WaitReadyAfterRestart => "wait_ready_after_restart",
            StepKind::AssertRowAfterRestart => "assert_row_after_restart",
            StepKind::ReadSseUntilApproval => "read_sse_until_approval",
            StepKind::PostApproval => "post_approval",
            StepKind::ReadSseToEnd => "read_sse_to_end",
            StepKind::ReadApiBeforeRestart => "read_api_before_restart",
            StepKind::AssertReadAfterRestart => "assert_read_after_restart",
        }
    }
}

impl fmt::Display for StepKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    Passed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Receipt {
    ServerStarted {
        pid: u32,
        command: Vec<String>,
    },
    Ready {
        status: u16,
        attempts: u32,
    },
    PreparePost {
        status: u16,
        request_body: serde_json::Value,
    },
    IntakePost {
        status: u16,
        request_body: Value,
    },
    SseEvent {
        name: String,
        data: String,
    },
    DurableRow {
        sql: String,
        rows: Vec<Value>,
    },
    ServerRestarted {
        stopped_pid: u32,
        pid: u32,
    },
    ApprovalPost {
        status: u16,
        request_body: Value,
    },
    ApiRead {
        path: String,
        body: Value,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub step: StepKind,
    pub outcome: StepOutcome,
    pub receipts: Vec<Receipt>,
    pub error: Option<ReplayError>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub plan: ReplayPlan,
    pub steps: Vec<StepRecord>,
    pub passed: bool,
    pub elapsed_ms: u64,
}

impl ReplayReport {
    pub fn step(&self, kind: StepKind) -> Option<&StepRecord> {
        self.steps.iter().find(|record| record.step == kind)
    }

    pub fn failures(&self) -> impl Iterator<Item = &StepRecord> + '_ {
        self.steps
            .iter()
            .filter(|record| record.outcome == StepOutcome::Failed)
    }
}
