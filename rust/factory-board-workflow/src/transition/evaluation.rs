use serde_json::{Map, Value, json};

use super::decision::RunDecision;

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub run: RunDecision,
    pub body: Map<String, Value>,
}

impl Decision {
    pub fn set_preceding_message(&mut self, message: &str) {
        self.body
            .insert("precedingMessage".to_owned(), json!(message));
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.body.clone())
    }
}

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
