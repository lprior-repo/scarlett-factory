use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use super::codec::RunId;
use super::port::RunView;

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
    WaitingBudget,
    Succeeded,
    Failed(FailureReason),
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running | Self::WaitingBudget)
    }

    pub fn display_text(self) -> String {
        match self {
            Self::Running => "running".to_string(),
            Self::WaitingBudget => "waiting-budget".to_string(),
            Self::Succeeded => "succeeded(completed)".to_string(),
            Self::Failed(reason) => format!("failed({})", reason.as_str()),
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Running => json!({"kind": "running"}),
            Self::WaitingBudget => json!({"kind": "waiting-budget"}),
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
    pub archived_at: Option<Timestamp>,
    pub labels: Value,
    pub workflow_slug: Option<String>,
    pub workflow_name: Option<String>,
    pub graph_name: Option<String>,
    pub node_count: Option<i64>,
    pub edge_count: Option<i64>,
    pub automation: Option<Value>,
    pub created_by: Option<Value>,
    pub repository_origin_url: Option<String>,
    pub goal: String,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub last_event_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    pub lifecycle_error: Option<String>,
}

impl RunRecord {
    pub fn new(
        id: RunId,
        title: impl Into<String>,
        status: RunStatus,
        created_at: Timestamp,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            status,
            parent_id: None,
            archived_at: None,
            labels: json!({}),
            workflow_slug: None,
            workflow_name: None,
            graph_name: None,
            node_count: None,
            edge_count: None,
            automation: None,
            created_by: None,
            repository_origin_url: None,
            goal: String::new(),
            created_at,
            started_at: None,
            last_event_at: None,
            completed_at: None,
            lifecycle_error: None,
        }
    }
}

fn wall_time(run: &RunRecord, now: Timestamp) -> Value {
    let Some(started) = run.started_at else {
        return Value::Null;
    };
    let elapsed = run.completed_at.unwrap_or(now).as_millisecond() - started.as_millisecond();
    json!({
        "wall_time_ms": elapsed.max(0),
        "inference_time_ms": 0,
        "tool_time_ms": 0,
        "active_time_ms": 0,
    })
}

fn name_from_path(path: &str) -> Option<&str> {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let repo = path.rfind('/').unwrap_or(0);
    let start = path[..repo].rfind('/').map_or(0, |slash| slash + 1);
    path.get(start..).filter(|name| !name.is_empty())
}

fn repository_name(origin: &str) -> Option<&str> {
    if let Some((_, path)) = origin
        .strip_prefix("git@")
        .and_then(|remote| remote.split_once(':'))
    {
        return name_from_path(path);
    }
    let (_, remote) = origin.split_once("://")?;
    let (_, path) = remote.split_once('/')?;
    let path = path.split(['?', '#']).next().unwrap_or(path);
    name_from_path(path)
}

fn repository(origin: Option<&str>) -> Value {
    let Some(origin) = origin.filter(|origin| !origin.trim().is_empty()) else {
        return Value::Null;
    };
    let github = [
        "git@github.com:",
        "https://github.com/",
        "http://github.com/",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| origin.starts_with(prefix));
    json!({
        "name": repository_name(origin).unwrap_or("unknown"),
        "origin_url": origin,
        "provider": if github { "github" } else { "git" },
    })
}

pub fn run_json(view: &RunView) -> Value {
    let run = &view.run;
    let mut body = json!({
        "id": run.id.to_string(),
        "children_count": view.children,
        "title": run.title,
        "goal": run.goal,
        "workflow": {
            "slug": run.workflow_slug,
            "name": run.workflow_name,
            "graph_name": run.graph_name,
            "node_count": run.node_count,
            "edge_count": run.edge_count,
        },
        "automation": run.automation,
        "repository": repository(run.repository_origin_url.as_deref()),
        "created_by": run.created_by,
        "origin": {"kind": "api"},
        "labels": run.labels,
        "lifecycle": {
            "status": run.status.value(),
            "approval": Value::Null,
            "pending_control": Value::Null,
            "queue_position": Value::Null,
            "error": run.lifecycle_error.as_ref().map(|message| json!({"message": message})),
            "archived": run.archived_at.is_some(),
            "archived_at": run.archived_at,
        },
        "sandbox": Value::Null,
        "models": [],
        "source_directory": Value::Null,
        "timestamps": {
            "created_at": run.created_at,
            "started_at": run.started_at,
            "last_event_at": run.last_event_at,
            "completed_at": run.completed_at,
        },
        "timing": wall_time(run, view.observed_at),
        "usage": {"tokens": {}},
        "size": "XS",
        "ask_run_api": {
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
    });
    if let (Some(parent), Some(map)) = (run.parent_id, body.as_object_mut()) {
        map.insert("parent_id".to_string(), json!(parent.to_string()));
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
