//! Contract sources: `@mastra/core/dist/state-processor-B9kxpM53.js:145` (message),
//! `:150-185` (zod input schemas), `:335-351` (no-memory results), `:410-590` (tool bodies).
//! Over HTTP, `tools-B7fo5-OU.js:183-227` resolves the tool through the code agent's tool list and
//! calls `execute` without an agent in the context, so `isMemoryBacked` is false and every valid
//! task call answers with its no-memory result. Invalid input gets the original's validation error
//! from `factory-mastra-tool-input.rs`, which runs before `execute` exactly as `tools-*.js` does.

<<<<<<< HEAD
use super::factory_js_text::JsValue;
=======
>>>>>>> origin/main
use super::factory_mastra_tool_input::{Field, Js, Refine, Schema, Ty, validation_error};
use serde_json::{Value, json};

const NO_MEMORY_MESSAGE: &str = "Task tools require agent memory (a memory-backed thread). No task was recorded. Configure the agent with Memory to use the task list.";

const STATUS_OPTIONS: &[&str] = &["pending", "in_progress", "completed"];

/// `taskItemInputSchema`: `id` is optional, the other three fields are required.
const TASK_ITEM_INPUT: &[Field] = &[
    Field {
        name: "id",
        ty: Ty::Str { min_one: true },
        optional: true,
    },
    Field {
        name: "content",
        ty: Ty::Str { min_one: true },
        optional: false,
    },
    Field {
        name: "status",
        ty: Ty::Enum(STATUS_OPTIONS),
        optional: false,
    },
    Field {
        name: "activeForm",
        ty: Ty::Str { min_one: true },
        optional: false,
    },
];

const TASK_WRITE: Schema = Schema {
    fields: &[Field {
        name: "tasks",
        ty: Ty::Array(&Ty::Object(TASK_ITEM_INPUT)),
        optional: false,
    }],
    refine: None,
};

const TASK_UPDATE: Schema = Schema {
    fields: &[
        Field {
            name: "id",
            ty: Ty::Str { min_one: true },
            optional: false,
        },
        Field {
            name: "content",
            ty: Ty::Str { min_one: true },
            optional: true,
        },
        Field {
            name: "status",
            ty: Ty::Enum(STATUS_OPTIONS),
            optional: true,
        },
        Field {
            name: "activeForm",
            ty: Ty::Str { min_one: true },
            optional: true,
        },
    ],
    refine: Some(Refine {
        message: "Provide at least one field to update.",
        holds: update_has_a_field,
    }),
};

const TASK_COMPLETE: Schema = Schema {
    fields: &[Field {
        name: "id",
        ty: Ty::Str { min_one: true },
        optional: false,
    }],
    refine: None,
};

/// `z.object({})`: zod strips unknown keys, so any object is valid.
const TASK_CHECK: Schema = Schema {
    fields: &[],
    refine: None,
};

/// `input.content !== void 0 || input.status !== void 0 || input.activeForm !== void 0`.
fn update_has_a_field(input: &Js) -> bool {
    ["content", "status", "activeForm"]
        .iter()
        .any(|key| input.field(key).is_some())
}

/// The four task tools the code agent exposes.
#[derive(Clone, Copy)]
pub(super) enum TaskTool {
    Write,
    Update,
    Complete,
    Check,
}

impl TaskTool {
    pub(super) fn parse(tool_id: &str) -> Option<Self> {
        match tool_id {
            "task_write" => Some(Self::Write),
            "task_update" => Some(Self::Update),
            "task_complete" => Some(Self::Complete),
            "task_check" => Some(Self::Check),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Write => "task_write",
            Self::Update => "task_update",
            Self::Complete => "task_complete",
            Self::Check => "task_check",
        }
    }

    fn schema(self) -> &'static Schema {
        match self {
            Self::Write => &TASK_WRITE,
            Self::Update => &TASK_UPDATE,
            Self::Complete => &TASK_COMPLETE,
            Self::Check => &TASK_CHECK,
        }
    }

<<<<<<< HEAD
    /// The original's validation error for `data`, if `data` fails the input schema. Runs
    /// before the tool body, as `tools-*.js` does.
    pub(super) fn invalid_input(self, data: &JsValue) -> Option<String> {
        validation_error(self.id(), self.schema(), data)
    }

    /// The tool's response for `data`: the original's validation error when `data` fails the
    /// input schema, otherwise its no-memory result.
    pub(super) fn answer(self, data: &JsValue) -> String {
        validation_error(self.id(), self.schema(), data)
            .unwrap_or_else(|| self.no_memory().to_string())
=======
    /// The tool's response for `data`: the original's validation error when `data` fails the
    /// input schema, otherwise its no-memory result.
    pub(super) fn answer(self, data: &Value) -> Value {
        validation_error(self.id(), self.schema(), data).unwrap_or_else(|| self.no_memory())
>>>>>>> origin/main
    }

    fn no_memory(self) -> Value {
        if matches!(self, Self::Check) {
            json!({
                "content": NO_MEMORY_MESSAGE,
                "tasks": [],
                "summary": {
                    "total": 0,
                    "completed": 0,
                    "inProgress": 0,
                    "pending": 0,
                    "incomplete": 0,
                    "hasTasks": false,
                    "allCompleted": false
                },
                "incompleteTasks": [],
                "isError": true
            })
        } else {
            json!({"content": NO_MEMORY_MESSAGE, "tasks": [], "isError": true})
        }
    }
}

#[cfg(test)]
mod tests {
<<<<<<< HEAD
    use super::super::factory_js_text::json_value;
    use super::{JsValue, TaskTool};
    use serde_json::{Value, json};

    fn answer(tool: &str, data: &Value) -> Value {
        let raw = json_value(data.to_string().as_bytes()).unwrap_or(JsValue::Null);
        TaskTool::parse(tool).map_or(Value::Null, |tool| {
            serde_json::from_str(&tool.answer(&raw)).unwrap_or(Value::Null)
        })
=======
    use super::TaskTool;
    use serde_json::{Value, json};

    fn answer(tool: &str, data: &Value) -> Value {
        TaskTool::parse(tool).map_or(Value::Null, |tool| tool.answer(data))
>>>>>>> origin/main
    }

    #[test]
    fn task_write_answers_valid_lists_and_rejects_bad_items() {
        let valid = json!({"tasks": [
            {"content": "Fix bug", "status": "in_progress", "activeForm": "Fixing bug"},
            {"id": "task_x", "content": "Ship", "status": "pending", "activeForm": "Shipping"}
        ]});
        assert_eq!(answer("task_write", &valid)["isError"], json!(true));
        assert_eq!(
            answer("task_write", &json!({"tasks": []}))["tasks"],
            json!([])
        );
        let bad_status = json!({"tasks": [
            {"content": "Fix bug", "status": "done", "activeForm": "Fixing bug"}
        ]});
        assert_eq!(answer("task_write", &bad_status)["error"], json!(true));
        let null_id = json!({"tasks": [
            {"id": null, "content": "Fix bug", "status": "pending", "activeForm": "Fixing bug"}
        ]});
        assert_eq!(answer("task_write", &null_id)["isError"], json!(true));
        assert_eq!(answer("task_write", &json!({}))["error"], json!(true));
    }

    #[test]
    fn task_write_empty_content_is_a_validation_error() {
        let empty = json!({"tasks": [
            {"content": "", "status": "pending", "activeForm": "Fixing bug"}
        ]});
        assert_eq!(answer("task_write", &empty)["error"], json!(true));
    }

    #[test]
    fn task_update_requires_id_and_at_least_one_field() {
        assert_eq!(
            answer("task_update", &json!({"id": "a", "status": "completed"}))["isError"],
            json!(true)
        );
        assert_eq!(
            answer("task_update", &json!({"id": "a"}))["error"],
            json!(true)
        );
        assert_eq!(
            answer("task_update", &json!({"status": "completed"}))["error"],
            json!(true)
        );
        assert_eq!(
            answer("task_update", &json!({"id": "a", "content": ""}))["error"],
            json!(true)
        );
    }

    #[test]
    fn task_check_accepts_any_object_and_rejects_arrays() {
        let check = answer("task_check", &json!({}));
        assert_eq!(check["isError"], json!(true));
        assert_eq!(check["summary"]["allCompleted"], json!(false));
        assert_eq!(answer("task_check", &json!([]))["error"], json!(true));
    }

    #[test]
    fn only_the_four_task_tools_are_claimed() {
        assert!(TaskTool::parse("task_complete").is_some());
        assert!(TaskTool::parse("task_list").is_none());
    }
}
