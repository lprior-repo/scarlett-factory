use serde_json::Value;

use crate::turn::turn_task_tools::TaskToolName;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall<N = TaskToolName> {
    call_id: String,
    name: N,
    trigger: String,
    args: Value,
}

impl<N: Copy + AsRef<str>> ToolCall<N> {
    pub fn new(call_id: String, name: N, trigger: String, args: Value) -> Self {
        Self {
            call_id,
            name,
            trigger,
            args,
        }
    }

    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    pub fn name(&self) -> N {
        self.name
    }

    pub fn trigger(&self) -> &str {
        &self.trigger
    }

    pub fn args(&self) -> &Value {
        &self.args
    }
}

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

    #[test]
    fn non_trivial_arguments_survive_wrapping_verbatim() {
        let args = json!({"tasks":[{"id":"t1","count":3}],"dry_run":true});
        let call = ToolCall::new(
            "call_1".into(),
            TaskToolName::Write,
            "item_9".into(),
            args.clone(),
        );
        assert_eq!(call.args(), &args);
        let result = json!({"isError":false,"content":"done"});
        let executed = ExecutedCall::new(call, result.clone());
        // The wrapper must delegate to the wrapped call, not substitute a
        // default such as an empty object.
        assert_eq!(executed.args(), &args);
        assert_eq!(executed.call().args(), &args);
        assert_eq!(executed.result(), &result);
        let scalar = ToolCall::new(
            "call_2".into(),
            TaskToolName::Check,
            "item_10".into(),
            json!(null),
        );
        assert_eq!(scalar.args(), &json!(null));
    }
}
