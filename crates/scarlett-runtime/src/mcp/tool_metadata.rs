use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HintOrder {
    Read,
    Mutation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolAnnotations {
    pub title: &'static str,
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub idempotent_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
    order: HintOrder,
}

impl ToolAnnotations {
    const fn read(title: &'static str) -> Self {
        Self {
            title,
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            order: HintOrder::Read,
        }
    }

    const fn additive(title: &'static str, open_world: bool) -> Self {
        Self {
            title,
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: None,
            open_world_hint: Some(open_world),
            order: HintOrder::Mutation,
        }
    }

    const fn toggle(title: &'static str) -> Self {
        Self {
            title,
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            order: HintOrder::Mutation,
        }
    }

    const fn changes(title: &'static str, open_world: bool) -> Self {
        Self {
            title,
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            idempotent_hint: None,
            open_world_hint: Some(open_world),
            order: HintOrder::Mutation,
        }
    }

    pub fn to_value(self) -> Value {
        let mut object = Map::new();
        insert_hint(&mut object, "readOnlyHint", self.read_only_hint);
        insert_hint(&mut object, "destructiveHint", self.destructive_hint);
        match self.order {
            HintOrder::Read => {
                insert_hint(&mut object, "idempotentHint", self.idempotent_hint);
                insert_hint(&mut object, "openWorldHint", self.open_world_hint);
            }
            HintOrder::Mutation => {
                insert_hint(&mut object, "openWorldHint", self.open_world_hint);
                insert_hint(&mut object, "idempotentHint", self.idempotent_hint);
            }
        }
        object.insert("title".to_owned(), Value::String(self.title.to_owned()));
        Value::Object(object)
    }
}

fn insert_hint(object: &mut Map<String, Value>, name: &str, hint: Option<bool>) {
    if let Some(value) = hint {
        object.insert(name.to_owned(), Value::Bool(value));
    }
}

pub const FACTORY_TOOL_ANNOTATIONS: [(&str, ToolAnnotations); 18] = [
    (
        "factory_list_work_items",
        ToolAnnotations::read("List work items"),
    ),
    (
        "factory_inspect_work_item",
        ToolAnnotations::read("Inspect a work item"),
    ),
    (
        "factory_list_attention",
        ToolAnnotations::read("List items that need attention"),
    ),
    (
        "factory_list_audit_events",
        ToolAnnotations::read("List audit events"),
    ),
    (
        "factory_create_work_item",
        ToolAnnotations::additive("Create a work item", false),
    ),
    (
        "factory_update_work_item",
        ToolAnnotations::changes("Update a work item", false),
    ),
    (
        "factory_transition_work_item",
        ToolAnnotations::changes("Move a work item to another stage", false),
    ),
    (
        "factory_retry_decision",
        ToolAnnotations::additive("Retry a failed decision", false),
    ),
    (
        "factory_dismiss_decision",
        ToolAnnotations::changes("Dismiss a decision", false),
    ),
    (
        "factory_resolve_proposal",
        ToolAnnotations::changes("Approve or reject a proposal", false),
    ),
    (
        "factory_subscribe_work_item",
        ToolAnnotations::toggle("Follow a work item"),
    ),
    (
        "factory_unsubscribe_work_item",
        ToolAnnotations::toggle("Stop following a work item"),
    ),
    (
        "factory_start_session",
        ToolAnnotations::additive("Start an agent session", true),
    ),
    (
        "factory_signal_session",
        ToolAnnotations::additive("Message a running session", true),
    ),
    (
        "factory_message_origin",
        ToolAnnotations::additive("Reply to the session that started this one", false),
    ),
    (
        "factory_answer_approval",
        ToolAnnotations::changes("Answer a session approval request", true),
    ),
    ("search", ToolAnnotations::read("Search work items")),
    ("fetch", ToolAnnotations::read("Fetch a work item")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolMetadata {
    pub name: String,
    pub annotations: Option<ToolAnnotations>,
}

impl McpToolMetadata {
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("name".to_owned(), Value::String(self.name.clone()));
        let annotations = self
            .annotations
            .map_or(Value::Null, ToolAnnotations::to_value);
        object.insert("annotations".to_owned(), annotations);
        Value::Object(object)
    }
}

pub fn tool_annotations(name: &str) -> Option<&'static ToolAnnotations> {
    FACTORY_TOOL_ANNOTATIONS
        .iter()
        .find(|(tool_name, _)| *tool_name == name)
        .map(|(_, annotations)| annotations)
}

pub fn visible_tool_metadata(
    factory_tool_names: &[&str],
    persisted_session: Option<bool>,
) -> Vec<McpToolMetadata> {
    crate::mcp::visible_tool_names(factory_tool_names, persisted_session != Some(false))
        .into_iter()
        .map(|name| McpToolMetadata {
            annotations: tool_annotations(&name).copied(),
            name,
        })
        .collect()
}
