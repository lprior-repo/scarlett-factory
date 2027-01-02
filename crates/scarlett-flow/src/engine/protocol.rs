use crate::graph::{EdgeId, NodeId, Rule};
use crate::ids::{FiringId, ScopeId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Success,
    PartialSuccess,
    Failure,
    TimedOut,
    Skipped,
    Cancelled,
}

const _: () = assert!(core::mem::size_of::<Status>() == core::mem::size_of::<u8>());

impl Status {
    #[must_use]
    pub const fn success(self) -> bool {
        match self {
            Self::Success | Self::PartialSuccess => {
                assert!(matches!(self, Self::Success | Self::PartialSuccess));
                assert!(!matches!(
                    self,
                    Self::Failure | Self::TimedOut | Self::Skipped | Self::Cancelled
                ));
                true
            }
            Self::Failure | Self::TimedOut | Self::Skipped | Self::Cancelled => {
                assert!(matches!(
                    self,
                    Self::Failure | Self::TimedOut | Self::Skipped | Self::Cancelled
                ));
                assert!(!matches!(self, Self::Success | Self::PartialSuccess));
                false
            }
        }
    }

    #[must_use]
    pub const fn failed(self) -> bool {
        match self {
            Self::Failure | Self::TimedOut => {
                assert!(matches!(self, Self::Failure | Self::TimedOut));
                assert!(!matches!(
                    self,
                    Self::Success | Self::PartialSuccess | Self::Skipped | Self::Cancelled
                ));
                true
            }
            Self::Success | Self::PartialSuccess | Self::Skipped | Self::Cancelled => {
                assert!(matches!(
                    self,
                    Self::Success | Self::PartialSuccess | Self::Skipped | Self::Cancelled
                ));
                assert!(!matches!(self, Self::Failure | Self::TimedOut));
                false
            }
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        assert!(matches!(
            self,
            Self::Success
                | Self::PartialSuccess
                | Self::Failure
                | Self::TimedOut
                | Self::Skipped
                | Self::Cancelled
        ));
        let text = match self {
            Self::Success => "success",
            Self::PartialSuccess => "partial_success",
            Self::Failure => "failure",
            Self::TimedOut => "timed_out",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        };
        assert!(text.len() >= 4);
        text
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Success,
    Failed,
    Cancelled,
}

const _: () = assert!(core::mem::size_of::<RunStatus>() == core::mem::size_of::<u8>());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub status: Status,
    pub output: Rc<Value>,
    pub class: Option<String>,
    pub kv: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub metrics: Map<String, Value>,
    pub original: Option<Box<Outcome>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splice: Option<crate::splice::Splice>,
}

impl Outcome {
    #[must_use]
    pub fn new(status: Status, output: Value) -> Self {
        let outcome = Self {
            status,
            output: Rc::new(output),
            class: None,
            kv: BTreeMap::new(),
            message: None,
            metrics: Map::new(),
            original: None,
            splice: None,
        };
        assert!(matches!(
            outcome.status,
            Status::Success
                | Status::PartialSuccess
                | Status::Failure
                | Status::TimedOut
                | Status::Skipped
                | Status::Cancelled
        ));
        assert!(outcome.original.is_none());
        assert!(outcome.splice.is_none());
        assert!(Rc::strong_count(&outcome.output) == 1);
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn outcome_roundtrip_preserves_nested_original_and_metrics() -> Result<(), serde_json::Error> {
        let mut metrics = Map::new();
        metrics.insert("latency_ms".to_owned(), json!(12.5));
        metrics.insert("nested".to_owned(), json!({"samples": [1, 2, 3]}));

        let mut original = Outcome::new(Status::Failure, json!({"reason": "upstream"}));
        original.message = Some("structured failure".to_owned());
        original.metrics.insert("attempt".to_owned(), json!(2));

        let mut outcome = Outcome::new(Status::PartialSuccess, json!({"value": true}));
        outcome.message = Some("retained failure details".to_owned());
        outcome.metrics = metrics;
        outcome.original = Some(Box::new(original));

        let encoded = serde_json::to_value(&outcome)?;
        let decoded: Outcome = serde_json::from_value(encoded)?;

        assert_eq!(decoded, outcome);
        assert_eq!(decoded.original, outcome.original);
        Ok(())
    }

    #[test]
    fn outcome_roundtrip_accepts_pre_message_payload_with_class() -> Result<(), serde_json::Error> {
        let payload = json!({
            "status": "success",
            "output": {"value": true},
            "class": "legacy-success",
            "kv": {}
        });

        let outcome: Outcome = serde_json::from_value(payload)?;
        assert_eq!(outcome.class.as_deref(), Some("legacy-success"));
        assert_eq!(outcome.message, None);
        assert!(outcome.metrics.is_empty());

        let encoded = serde_json::to_value(&outcome)?;
        let decoded: Outcome = serde_json::from_value(encoded)?;
        assert_eq!(decoded, outcome);
        Ok(())
    }
}

impl Default for Status {
    fn default() -> Self {
        let status = Self::Success;
        assert!(matches!(status, Self::Success));
        assert!(!matches!(status, Self::Failure | Self::TimedOut));
        status
    }
}

impl Default for RunStatus {
    fn default() -> Self {
        let status = Self::Success;
        assert!(matches!(status, Self::Success));
        assert!(!matches!(status, Self::Failed | Self::Cancelled));
        status
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub edge: EdgeId,
    pub from: FiringId,
    pub generation: u32,
    pub payload: Rc<Value>,
}

const EMPTY_FAN_EDGE_BASE: u32 = u32::MAX / 2;

impl Token {
    #[must_use]
    pub fn entry_edge(node: NodeId) -> EdgeId {
        EdgeId::new(u32::MAX.saturating_sub(node.get()))
    }

    #[must_use]
    pub fn empty_fan_edge(node: NodeId) -> EdgeId {
        EdgeId::new(EMPTY_FAN_EDGE_BASE.saturating_sub(node.get()))
    }

    #[must_use]
    pub fn is_empty_fan(&self) -> bool {
        self.from.get() == 0 && self.edge.get() <= EMPTY_FAN_EDGE_BASE
    }

    #[must_use]
    pub fn sourceless_edge_for(&self, node: NodeId) -> bool {
        self.edge == Self::entry_edge(node) || self.edge == Self::empty_fan_edge(node)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Admission {
    Admit,
    Skip(Outcome),
    Block(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    Root,
    Group(String),
    Fan(NodeId),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Control {
    Cancel,
    Kill,
    Deliver(Value),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub edge: EdgeId,
    pub weight: u32,
    pub target: NodeId,
    pub rank: Option<i64>,
    pub restart: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub group: u32,
    pub tier: Option<u32>,
    pub rule: Rule,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub group: u32,
    pub edge: Option<EdgeId>,
    pub draw: Option<u64>,
    pub reason: Option<String>,
    pub blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Started {
        context: Rc<Value>,
        entry: Option<NodeId>,
        execution: u32,
        max_executions: u32,
    },
    StartedUnder {
        rules: super::rules::RulesVersion,
        context: Rc<Value>,
        entry: Option<NodeId>,
        execution: u32,
        max_executions: u32,
    },
    StartedWithCounts {
        context: Rc<Value>,
        entry: Option<NodeId>,
        execution: u32,
        max_executions: u32,
        prior_firings: BTreeMap<NodeId, u32>,
    },
    Admitted {
        firing: Option<FiringId>,
        attempt: u32,
        decision: Admission,
    },
    StepStarted {
        firing: FiringId,
        attempt: u32,
    },
    Progress {
        firing: FiringId,
        attempt: u32,
        value: Value,
    },
    Finished {
        firing: FiringId,
        attempt: u32,
        outcome: Outcome,
    },
    Routed {
        firing: FiringId,
        attempt: u32,
        choices: Vec<Choice>,
    },
    Elapsed {
        firing: FiringId,
        attempt: u32,
    },
    Cancel(Target),
    Kill(Target),
    Deliver {
        firing: FiringId,
        value: Value,
    },
    Acquired(ScopeId),
    ScopeFailed(ScopeId),
    RejectedPayload,
}

impl Event {
    #[must_use]
    pub fn started(
        rules: super::rules::Rules,
        context: Rc<Value>,
        entry: Option<NodeId>,
        execution: u32,
        max_executions: u32,
    ) -> Self {
        if rules == super::rules::Rules::ORIGINAL {
            Self::Started {
                context,
                entry,
                execution,
                max_executions,
            }
        } else {
            Self::StartedUnder {
                rules: rules.version(),
                context,
                entry,
                execution,
                max_executions,
            }
        }
    }

    #[must_use]
    pub fn is_start(&self) -> bool {
        matches!(
            self,
            Self::Started { .. } | Self::StartedUnder { .. } | Self::StartedWithCounts { .. }
        )
    }

    #[must_use]
    pub fn start_view(&self) -> Option<(u32, &Rc<Value>)> {
        match self {
            Self::Started {
                execution, context, ..
            }
            | Self::StartedUnder {
                execution, context, ..
            }
            | Self::StartedWithCounts {
                execution, context, ..
            } => Some((*execution, context)),
            _ => None,
        }
    }
}

impl Default for Event {
    fn default() -> Self {
        let event = Self::Started {
            context: Rc::new(Value::Object(serde_json::Map::new())),
            entry: None,
            execution: 0,
            max_executions: 32,
        };
        assert!(matches!(&event, Self::Started { .. }));
        assert!(matches!(
            &event,
            Self::Started {
                max_executions: 32,
                ..
            }
        ));
        event
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    UnknownFiring,
    UnknownEntryNode,
    UnknownNode,
    WrongAttempt,
    UnexpectedRetry,
    UnknownDecision,
    DecisionMismatch,
    InvalidRouting,
    InvalidEvent,
    AfterFinish,
    AlreadyFinished,
    Evaluation,
    Budget,
    AdmissionBlocked,
    RoutingBlocked,
    Fallthrough,
    ScopeFailed,
    WorkspaceCheckpoint,
    Expansion,
    Limit,
    RestartLimit,
    QuorumUnreachable {
        node: NodeId,
        needed: u32,
        available: u32,
    },
    UnsupportedRules,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Record {
    Host(Event),
    Emitted {
        to: NodeId,
        token: Token,
    },
    Applied {
        firing: FiringId,
        group: u32,
        edge: Option<EdgeId>,
    },
    Expanded {
        node: NodeId,
        generation: u32,
        copies: Vec<Vec<NodeId>>,
        items: Rc<Value>,
    },
    FailFast(NodeId),
    Error(ErrorKind),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    Admit {
        firing: Option<FiringId>,
        attempt: u32,
    },
    Resolve {
        firing: FiringId,
        attempt: u32,
        groups: Vec<Proposal>,
        restart_allowed: bool,
    },
    Start {
        firing: FiringId,
        node: NodeId,
        attempt: u32,
        generation: u32,
        scope: ScopeId,
        inputs: Vec<Token>,
        config: Rc<Value>,
    },
    Control {
        firing: FiringId,
        control: Control,
    },
    Retry {
        firing: FiringId,
        attempt: u32,
        delay_ms: u64,
    },
    Acquire(ScopeId),
    Release(ScopeId),
    Finish {
        status: RunStatus,
        restart: Option<NodeId>,
        never_ran: Vec<NodeId>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Out {
    pub records: Vec<Record>,
    pub commands: Vec<Command>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct NodeResult {
    pub status: Status,
    pub output: Rc<Value>,
    pub generation: u32,
    pub attempts: u32,
}
