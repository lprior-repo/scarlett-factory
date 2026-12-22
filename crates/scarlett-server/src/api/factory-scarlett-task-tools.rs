use super::factory_scarlett_tool_input::{
    Field, Js, Refine, Schema, Ty, validation_error, validation_error_json,
};
use serde_json::{Value, json};

const NO_MEMORY_MESSAGE: &str = "Task tools require agent memory (a memory-backed thread). No task was recorded. Configure the agent with Memory to use the task list.";

const STATUS_OPTIONS: &[&str] = &["pending", "in_progress", "completed"];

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

const TASK_CHECK: Schema = Schema {
    fields: &[],
    refine: None,
};

fn update_has_a_field(input: &Js) -> bool {
    ["content", "status", "activeForm"]
        .iter()
        .any(|key| input.field(key).is_some())
}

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

    pub(super) fn validation_error(self, data: &Value) -> Option<Value> {
        validation_error(self.id(), self.schema(), data)
    }

    pub(super) fn http_answer(self, data: &Value) -> String {
        validation_error_json(self.id(), self.schema(), data)
            .unwrap_or_else(|| self.no_memory().to_string())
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
    use super::TaskTool;
    use serde_json::{Value, json};

    fn answer(tool: &str, data: &Value) -> Value {
        serde_json::from_str(&TaskTool::parse(tool).unwrap().http_answer(data)).unwrap()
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
