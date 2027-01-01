use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};

use super::codec::RunId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureReason {
    WorkflowError,
    Cancelled,
    Terminated,
}

impl FailureReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::WorkflowError => "workflow_error",
            Self::Cancelled => "cancelled",
            Self::Terminated => "terminated",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed(FailureReason),
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }

    pub fn display_text(self) -> String {
        match self {
            Self::Running => "running".to_string(),
            Self::Succeeded => "succeeded(completed)".to_string(),
            Self::Failed(reason) => format!("failed({})", reason.as_str()),
        }
    }

    pub(crate) fn board_rank(self) -> u8 {
        match self {
            Self::Running => 3,
            Self::Succeeded => 5,
            Self::Failed(_) => 6,
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Running => json!({"kind": "running"}),
            Self::Succeeded => json!({"kind": "succeeded", "reason": "completed"}),
            Self::Failed(reason) => json!({"kind": "failed", "reason": reason.as_str()}),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunRecord {
    pub id: RunId,
    pub title: String,
    pub status: RunStatus,
    pub parent_id: Option<RunId>,
    pub archived_at: Option<DateTime<Utc>>,
    pub labels: Value,
    pub workflow_slug: Option<String>,
    pub workflow_name: Option<String>,
    pub repository_origin_url: Option<String>,
    pub goal: String,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl RunRecord {
    pub fn new(id: RunId, title: impl Into<String>, status: RunStatus, created_at: DateTime<Utc>) -> Self {
        Self {
            id,
            title: title.into(),
            status,
            parent_id: None,
            archived_at: None,
            labels: json!({}),
            workflow_slug: None,
            workflow_name: None,
            repository_origin_url: None,
            goal: String::new(),
            created_at,
            started_at: None,
            completed_at: None,
        }
    }
}

fn timestamp(value: Option<DateTime<Utc>>) -> Value {
    value.map_or(Value::Null, |at| json!(at.to_rfc3339()))
}

pub fn run_json(run: &RunRecord, children_count: u64) -> Value {
    let archived = run.archived_at.is_some();
    json!({
        "id": run.id.to_string(),
        "parent_id": run.parent_id.map(|id| id.to_string()),
        "children_count": children_count,
        "title": run.title,
        "goal": run.goal,
        "workflow": {
            "slug": run.workflow_slug,
            "name": run.workflow_name,
            "graph_name": Value::Null,
            "node_count": 0,
            "edge_count": 0,
        },
        "automation": Value::Null,
        "repository": Value::Null,
        "created_by": {"kind": "system", "system_kind": "engine"},
        "origin": {"kind": "api"},
        "labels": run.labels,
        "lifecycle": {
            "status": run.status.value(),
            "approval": Value::Null,
            "pending_control": Value::Null,
            "queue_position": Value::Null,
            "error": Value::Null,
            "archived": archived,
            "archived_at": timestamp(run.archived_at),
        },
        "sandbox": Value::Null,
        "models": [],
        "source_directory": Value::Null,
        "timestamps": {
            "created_at": run.created_at.to_rfc3339(),
            "started_at": timestamp(run.started_at),
            "last_event_at": Value::Null,
            "completed_at": timestamp(run.completed_at),
        },
        "timing": Value::Null,
        "usage": {"tokens": {}},
        "size": "XS",
        "ask_fabro": {
            "available": false,
            "unavailable_reason": "no_sandbox",
            "default_model": Value::Null,
        },
        "diff": Value::Null,
        "pull_request": Value::Null,
        "current_question": Value::Null,
        "superseded_by": Value::Null,
        "retried_from": Value::Null,
        "links": {"web": Value::Null},
    })
}

pub fn without_parent_id(mut body: Value) -> Value {
    if let Some(map) = body.as_object_mut() {
        if map.get("parent_id") == Some(&Value::Null) {
            map.remove("parent_id");
        }
    }
    body
}

#[derive(Serialize)]
pub struct PageMeta {
    pub has_more: bool,
    pub total: u64,
}

#[derive(Serialize)]
pub struct PageBody {
    pub data: Vec<Value>,
    pub meta: PageMeta,
}

pub fn status_rank(run: &RunRecord) -> u8 {
    if run.archived_at.is_some() {
        7
    } else {
        run.status.board_rank()
    }
}
