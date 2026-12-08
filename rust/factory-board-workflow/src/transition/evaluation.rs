//! The decisions an accepted transition carries, and the evaluation a commit records
//! (`evaluation` in `#commit`).

use serde_json::{Map, Value, json};

use super::decision::RunDecision;

/// A decision a transition hands the dispatcher: its run classification and its JSON body.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub run: RunDecision,
    pub body: Map<String, Value>,
}

impl Decision {
    /// Adds the message a human's move sends ahead of the skill (`precedingMessage`).
    pub fn set_preceding_message(&mut self, message: &str) {
        self.body
            .insert("precedingMessage".to_owned(), json!(message));
    }

    /// The decision as the dispatcher reads it.
    pub fn to_json(&self) -> Value {
        Value::Object(self.body.clone())
    }
}

/// The outcome a commit records (`evaluation`).
#[derive(Debug, Clone, PartialEq)]
pub enum Evaluation {
    Accepted {
        accepted_intent: bool,
        decisions: Vec<Decision>,
    },
    Rejected {
        code: String,
        reason: String,
    },
}

impl Evaluation {
    /// The evaluation as the commit stores it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Accepted {
                accepted_intent,
                decisions,
            } => json!({
                "outcome": "accepted",
                "intents": { "accepted": accepted_intent },
                "decisions": decisions.iter().map(Decision::to_json).collect::<Vec<_>>(),
            }),
            Self::Rejected { code, reason } => json!({
                "outcome": "rejected",
                "code": code,
                "reason": reason,
            }),
        }
    }
}
