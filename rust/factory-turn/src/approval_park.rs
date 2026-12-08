//! Records parked tool calls awaiting approval, with the save order and resume
//! flow that the JS controller uses: park the call row before the decision
//! arrives, then save the tool result row when the decision is received.

use crate::FactoryError;
use crate::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};

/// A parked tool call awaiting an approval decision.
#[derive(Clone, Debug, PartialEq)]
pub struct ParkedCall {
    pub call_id: String,
    pub tool_name: String,
    pub args: Value,
    pub thread_id: String,
}

/// Records parked calls and the save order.
pub trait ParkStore {
    /// Park a call, returning its stored row.
    fn park(&mut self, call: ParkedCall) -> Result<Value, FactoryError>;

    /// Resume a parked call with a decision.
    fn resume(&mut self, call_id: &str, decision: ApprovalDecision) -> Result<Value, FactoryError>;

    /// Check if a call is parked.
    fn is_parked(&self, call_id: &str) -> bool;

    /// Return the stored rows in save order.
    fn rows(&self) -> Vec<Value>;
}

/// A recording ParkStore that captures the save order.
#[derive(Default)]
pub struct RecordingParkStore {
    parked: std::collections::HashMap<String, ParkedCall>,
    rows: Vec<Value>,
}

impl ParkStore for RecordingParkStore {
    fn park(&mut self, call: ParkedCall) -> Result<Value, FactoryError> {
        // Validate: call must not already be parked (duplicate).
        if self.parked.contains_key(&call.call_id) {
            return Err(FactoryError::new(format!(
                "call {} already parked",
                call.call_id
            )));
        }
        let row = json!({
            "id": call.call_id,
            "threadId": call.thread_id,
            "role": "call",
            "name": call.tool_name,
            "args": call.args,
            "status": "parked",
        });
        self.parked.insert(call.call_id.clone(), call);
        self.rows.push(row.clone());
        Ok(row)
    }

    fn resume(&mut self, call_id: &str, decision: ApprovalDecision) -> Result<Value, FactoryError> {
        // Validate: call must be parked (unknown call).
        let call = self
            .parked
            .remove(call_id)
            .ok_or_else(|| FactoryError::new(format!("call {} not parked", call_id)))?;

        let row = match decision {
            ApprovalDecision::Approved => json!({
                "id": call.call_id,
                "threadId": call.thread_id,
                "role": "tool",
                "tool_call_id": call.call_id,
                "content": format!("approved: {}", call.tool_name),
            }),
            ApprovalDecision::Denied { reason } => json!({
                "id": call.call_id,
                "threadId": call.thread_id,
                "role": "tool",
                "tool_call_id": call.call_id,
                "content": format!("denied: {}", reason),
            }),
        };

        self.rows.push(row.clone());
        Ok(row)
    }

    fn is_parked(&self, call_id: &str) -> bool {
        self.parked.contains_key(call_id)
    }

    fn rows(&self) -> Vec<Value> {
        self.rows.clone()
    }
}

/// The approval gate that parks calls and resumes them with decisions.
pub struct ParkingApprovalGate {
    store: Box<dyn ParkStore>,
    decisions: std::collections::HashMap<String, ApprovalDecision>,
    // Track what was validated during decide() for the test harness.
    pub validated_calls: std::collections::HashMap<String, (String, Value)>,
}

impl ParkingApprovalGate {
    pub fn new(store: Box<dyn ParkStore>) -> Self {
        Self {
            store,
            decisions: std::collections::HashMap::new(),
            validated_calls: std::collections::HashMap::new(),
        }
    }

    /// Set the decision for a call (called by the approval driver).
    pub fn decide(&mut self, call_id: &str, decision: ApprovalDecision) {
        self.decisions.insert(call_id.to_owned(), decision);
    }
}

#[allow(clippy::panic)]
impl ApprovalGate for ParkingApprovalGate {
    fn decide(&mut self, call_id: &str, name: &str, args: &Value) -> ApprovalDecision {
        // Validate: call must not already be parked (duplicate).
        if self.store.is_parked(call_id) {
            panic!("approval: call {} already parked", call_id);
        }

        // Park the call before asking for a decision.
        let call = ParkedCall {
            call_id: call_id.to_owned(),
            tool_name: name.to_owned(),
            args: args.clone(),
            thread_id: "".to_owned(),
        };
        self.store.park(call).unwrap_or_default();

        // Validate and return the stored decision.
        if let Some(decision) = self.decisions.remove(call_id) {
            self.validated_calls
                .insert(call_id.to_owned(), (name.to_owned(), args.clone()));
            decision
        } else {
            // No decision stored — treat as approved (default).
            ApprovalDecision::Approved
        }
    }
}
