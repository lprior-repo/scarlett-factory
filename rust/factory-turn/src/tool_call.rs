//! A model's tool call and its executed result, as the task-tool route and the
//! event projection read them. `trigger` is the provider item that opened the
//! call, which the relay keys fragments by.

use serde_json::Value;

use crate::turn_task_tools::TaskToolName;

/// One tool call the model made, with its routed tool and arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    call_id: String,
    name: TaskToolName,
    trigger: String,
    args: Value,
}

impl ToolCall {
    pub fn new(call_id: String, name: TaskToolName, trigger: String, args: Value) -> Self {
        Self {
            call_id,
            name,
            trigger,
            args,
        }
    }

    /// The provider's id for this call, echoed back with its result.
    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    pub fn name(&self) -> TaskToolName {
        self.name
    }

    /// The provider item that triggered this call.
    pub fn trigger(&self) -> &str {
        &self.trigger
    }

    pub fn args(&self) -> &Value {
        &self.args
    }
}

/// A tool call paired with the result its handler produced.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecutedCall {
    call: ToolCall,
    result: Value,
}

impl ExecutedCall {
    pub fn new(call: ToolCall, result: Value) -> Self {
        Self { call, result }
    }

    pub fn call(&self) -> &ToolCall {
        &self.call
    }

    pub fn args(&self) -> &Value {
        self.call.args()
    }

    pub fn result(&self) -> &Value {
        &self.result
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn executed_call_exposes_the_call_it_wraps() {
        let call = ToolCall::new(
            "call_1".into(),
            TaskToolName::Check,
            "item_9".into(),
            json!({}),
        );
        let executed = ExecutedCall::new(call.clone(), json!("ok"));
        assert_eq!(executed.call(), &call);
        assert_eq!(executed.call().name(), TaskToolName::Check);
        assert_eq!(executed.call().trigger(), "item_9");
        assert_eq!(executed.args(), &json!({}));
        assert_eq!(executed.result(), &json!("ok"));
    }
}
