use std::collections::HashMap;

use serde_json::Value;

use crate::turn::{FactoryError, tool_call::ToolCall, turn_task_tools::TaskToolName};

#[derive(Debug)]
pub enum TaskFrame<'a, N: Copy + AsRef<str> = TaskToolName> {
    InputStart {
        call_id: &'a str,
        name: N,
    },
    InputDelta {
        call_id: &'a str,
        name: N,
        delta: &'a str,
    },
    InputEnd {
        call_id: &'a str,
    },
    Call(ToolCall<N>),
}

struct Input<N> {
    call_id: String,
    name: N,
    ended: bool,
}

pub struct TaskFrames<N: Copy + AsRef<str> = TaskToolName> {
    items: HashMap<String, Option<Input<N>>>,
    completed_call_ids: HashMap<String, ()>,
}

impl<N: Copy + AsRef<str>> Default for TaskFrames<N> {
    fn default() -> Self {
        Self {
            items: HashMap::new(),
            completed_call_ids: HashMap::new(),
        }
    }
}

impl<N: Copy + AsRef<str>> TaskFrames<N> {
    pub fn observe<'a>(
        &'a mut self,
        frame: &'a Value,
        active: &[N],
    ) -> Result<Option<TaskFrame<'a, N>>, FactoryError> {
        let item = frame
            .get("item")
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call"));
        match frame.get("type").and_then(Value::as_str) {
            Some("response.output_item.added") => match item {
                Some(item) => self.start(item, active).map(Some),
                None => Ok(None),
            },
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
            Some("response.output_item.done") => match item {
                Some(item) => self.complete(item).map(TaskFrame::Call).map(Some),
                None => Ok(None),
            },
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
        active: &[N],
    ) -> Result<TaskFrame<'a, N>, FactoryError> {
        let id = field(item, "id")?;
        let call_id = field(item, "call_id")?;
        let name = field(item, "name")?;
        let name = active
            .iter()
            .copied()
            .find(|active| active.as_ref() == name)
            .ok_or_else(|| FactoryError::new("provider requested an inactive task tool"))?;
        if self.completed_call_ids.contains_key(call_id)
            || self
                .items
                .values()
                .any(|slot| slot.as_ref().is_some_and(|input| input.call_id == call_id))
        {
            return Err(FactoryError::new("duplicate tool call id"));
        }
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

    fn input(&mut self, frame: &Value) -> Result<&mut Input<N>, FactoryError> {
        let id = field(frame, "item_id")?;
        self.items
            .get_mut(id)
            .and_then(Option::as_mut)
            .ok_or_else(|| FactoryError::new("unknown or closed tool input"))
    }

    fn complete(&mut self, item: &Value) -> Result<ToolCall<N>, FactoryError> {
        let id = field(item, "id")?;
        let Some(slot) = self.items.get_mut(id) else {
            return Err(FactoryError::new("tool output had no input"));
        };
        let Some(input) = slot.take() else {
            return Err(FactoryError::new("tool output already completed"));
        };
        if !input.ended
            || field(item, "call_id")? != input.call_id
            || field(item, "name")? != input.name.as_ref()
        {
            return Err(FactoryError::new(
                "tool output does not match the completed input",
            ));
        }
        let args = serde_json::from_str(field(item, "arguments")?)
            .map_err(|error| FactoryError::new(error.to_string()))?;
        self.completed_call_ids.insert(input.call_id.clone(), ());
        Ok(ToolCall::new(
            input.call_id,
            input.name,
            id.to_owned(),
            args,
        ))
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, FactoryError> {
    value
        .get(key)
        .and_then(Value::as_str)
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

    #[test]
    fn string_tool_names_require_activation_before_call_emission() -> Result<(), FactoryError> {
        let mut frames = TaskFrames::<&'static str>::default();
        let start = json!({ "type":"response.output_item.added", "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"list_agents"} });
        assert!(frames.observe(&start, &["list_agents"])?.is_some());
        let inactive = json!({ "type":"response.output_item.added", "item":{"type":"function_call","id":"fc_2","call_id":"call_2","name":"delete_agent"} });
        assert!(frames.observe(&inactive, &["list_agents"]).is_err());
        let end = json!({"type":"response.function_call_arguments.done", "item_id":"fc_1"});
        frames.observe(&end, &["list_agents"])?;
        let done = json!({ "type":"response.output_item.done", "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"list_agents","arguments":"{}"} });
        let Some(TaskFrame::Call(call)) = frames.observe(&done, &["list_agents"])? else {
            return Err(FactoryError::new("active string tool call was not emitted"));
        };
        assert_eq!(call.name(), "list_agents");
        Ok(())
    }

    #[test]
    fn a_replayed_call_id_never_streams_a_second_input() -> Result<(), FactoryError> {
        let active = [TaskToolName::Write];
        let mut frames = TaskFrames::default();
        let start = json!({ "type":"response.output_item.added", "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"task_write"} });
        assert!(matches!(
            frames.observe(&start, &active)?,
            Some(TaskFrame::InputStart {
                call_id: "call_1",
                ..
            })
        ));
        let end = json!({"type":"response.function_call_arguments.done", "item_id":"fc_1"});
        assert!(matches!(
            frames.observe(&end, &active)?,
            Some(TaskFrame::InputEnd { call_id: "call_1" })
        ));
        let done = json!({ "type":"response.output_item.done", "item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"task_write","arguments":"{}"} });
        assert!(matches!(
            frames.observe(&done, &active)?,
            Some(TaskFrame::Call(_))
        ));
        // A relay replay re-emits the finished call under a fresh item id: the
        // duplicate must fail closed instead of streaming a second input.
        let replay = json!({ "type":"response.output_item.added", "item":{"type":"function_call","id":"fc_2","call_id":"call_1","name":"task_write"} });
        assert!(frames.observe(&replay, &active).is_err());
        Ok(())
    }
}
