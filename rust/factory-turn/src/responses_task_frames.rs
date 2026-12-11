//! Validates OpenAI Responses function-call frames within one model step.
//! Partial input is observable, but only a completed, registered call is executable.

use std::collections::HashMap;

use serde_json::Value;

use crate::{FactoryError, tool_call::ToolCall, turn_task_tools::TaskToolName};

/// A streamed update to the tool input or a complete call ready for execution.
#[derive(Debug)]
pub enum TaskFrame<'a> {
    InputStart {
        call_id: &'a str,
        name: TaskToolName,
    },
    InputDelta {
        call_id: &'a str,
        name: TaskToolName,
        delta: &'a str,
    },
    InputEnd {
        call_id: &'a str,
    },
    Call(ToolCall),
}

struct Input {
    call_id: String,
    name: TaskToolName,
    ended: bool,
}

/// Per-model-step identities, keyed by the provider's output item ID. Closed
/// entries are retained until the step ends so retransmitting a frame can't
/// turn an already-executed call into a second write.
#[derive(Default)]
pub struct TaskFrames {
    items: HashMap<String, Option<Input>>,
}

impl TaskFrames {
    /// Consumes one classified Responses frame. Frames unrelated to tool input
    /// pass through without inspecting or copying their payloads.
    pub fn observe<'a>(
        &'a mut self,
        frame: &'a Value,
        active: &[TaskToolName],
    ) -> Result<Option<TaskFrame<'a>>, FactoryError> {
        match frame["type"].as_str() {
            Some("response.output_item.added") if frame["item"]["type"] == "function_call" => {
                self.start(&frame["item"], active).map(Some)
            }
            Some("response.function_call_arguments.delta") => {
                let input = self.input(frame)?;
                if input.ended {
                    return Err(FactoryError::new("tool input delta after input end"));
                }
                let delta = field(frame, "delta")?;
                Ok(Some(TaskFrame::InputDelta {
                    call_id: &input.call_id,
                    name: input.name,
                    delta,
                }))
            }
            Some("response.function_call_arguments.done") => {
                let input = self.input(frame)?;
                if input.ended {
                    return Err(FactoryError::new("duplicate tool input end"));
                }
                input.ended = true;
                Ok(Some(TaskFrame::InputEnd {
                    call_id: &input.call_id,
                }))
            }
            Some("response.output_item.done") if frame["item"]["type"] == "function_call" => {
                self.complete(&frame["item"]).map(TaskFrame::Call).map(Some)
            }
            Some("response.completed" | "response.incomplete")
                if self.items.values().any(Option::is_some) =>
            {
                Err(FactoryError::new(
                    "response ended with unfinished tool input",
                ))
            }
            _ => Ok(None),
        }
    }

    fn start<'a>(
        &mut self,
        item: &'a Value,
        active: &[TaskToolName],
    ) -> Result<TaskFrame<'a>, FactoryError> {
        let id = field(item, "id")?;
        let call_id = field(item, "call_id")?;
        let name = field(item, "name")?;
        let name = active
            .iter()
            .copied()
            .find(|active| active.as_str() == name)
            .ok_or_else(|| FactoryError::new("provider requested an inactive task tool"))?;
        use std::collections::hash_map::Entry;
        let Entry::Vacant(slot) = self.items.entry(id.to_owned()) else {
            return Err(FactoryError::new("duplicate tool item"));
        };
        slot.insert(Some(Input {
            call_id: call_id.to_owned(),
            name,
            ended: false,
        }));
        Ok(TaskFrame::InputStart { call_id, name })
    }

    fn input(&mut self, frame: &Value) -> Result<&mut Input, FactoryError> {
        let id = field(frame, "item_id")?;
        self.items
            .get_mut(id)
            .and_then(Option::as_mut)
            .ok_or_else(|| FactoryError::new("unknown or closed tool input"))
    }

    fn complete(&mut self, item: &Value) -> Result<ToolCall, FactoryError> {
        let id = field(item, "id")?;
        let Some(slot) = self.items.get_mut(id) else {
            return Err(FactoryError::new("tool output had no input"));
        };
        let Some(input) = slot.take() else {
            return Err(FactoryError::new("tool output already completed"));
        };
        if !input.ended
            || field(item, "call_id")? != input.call_id
            || field(item, "name")? != input.name.as_str()
        {
            return Err(FactoryError::new(
                "tool output does not match the completed input",
            ));
        }
        let args = serde_json::from_str(field(item, "arguments")?)
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(ToolCall::new(
            input.call_id,
            input.name,
            id.to_owned(),
            args,
        ))
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, FactoryError> {
    value[key]
        .as_str()
        .ok_or_else(|| FactoryError::new(format!("missing tool frame field {key}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn on_two_interleaved_items_only_the_finished_call_is_executable() -> Result<(), FactoryError> {
        let active = [TaskToolName::Write, TaskToolName::Check];
        let mut frames = TaskFrames::default();
        for (id, call_id, name) in [
            ("fc_1", "call_1", "task_write"),
            ("fc_2", "call_2", "task_check"),
        ] {
            let start = json!({ "type":"response.output_item.added", "item":{"type":"function_call","id":id,"call_id":call_id,"name":name} });
            assert!(
                matches!(frames.observe(&start, &active)?, Some(TaskFrame::InputStart { call_id: actual, .. }) if actual == call_id)
            );
        }
        let delta = json!({"type":"response.function_call_arguments.delta", "item_id":"fc_1", "delta":"{\"tasks\":"});
        assert!(matches!(
            frames.observe(&delta, &active)?,
            Some(TaskFrame::InputDelta {
                call_id: "call_1",
                name: TaskToolName::Write,
                ..
            })
        ));
        let end = json!({"type":"response.function_call_arguments.done", "item_id":"fc_2"});
        assert!(matches!(
            frames.observe(&end, &active)?,
            Some(TaskFrame::InputEnd { call_id: "call_2" })
        ));
        let done = json!({"type":"response.output_item.done", "item":{"type":"function_call","id":"fc_2","call_id":"call_2","name":"task_check","arguments":"{}"} });
        let Some(TaskFrame::Call(call)) = frames.observe(&done, &active)? else {
            return Err(FactoryError::new("finished tool call was not emitted"));
        };
        assert_eq!(call.name(), TaskToolName::Check);
        assert_eq!(call.args(), &json!({}));
        assert!(frames.observe(&done, &active).is_err());
        assert!(
            frames
                .observe(&json!({"type":"response.completed"}), &active)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn an_inactive_tool_never_becomes_executable() {
        let mut frames = TaskFrames::default();
        let start = json!({ "type":"response.output_item.added", "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"task_write"} });
        let done = json!({ "type":"response.output_item.done", "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"task_write","arguments":"{}"} });
        assert!(frames.observe(&start, &[TaskToolName::Check]).is_err());
        assert!(frames.observe(&done, &[TaskToolName::Check]).is_err());
    }
}
