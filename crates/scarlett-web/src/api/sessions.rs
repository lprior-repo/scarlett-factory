use serde::{Deserialize, Serialize};

use super::transport::{ApiError, encode, get_project, post_bare_for_project, post_project, project_header, project_path};

#[derive(Deserialize)]
pub(crate) struct ActiveThreads {
    runs: Vec<ActiveThread>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ActiveThread {
    #[serde(rename = "threadId")]
    thread_id: String,
}

impl ActiveThreads {
    pub(crate) fn may_run(&self, thread_id: &str) -> bool {
        self.truncated || self.runs.iter().any(|run| run.thread_id == thread_id)
    }
}

pub(crate) async fn active_threads(project: &str) -> Result<ActiveThreads, ApiError> {
    get_project("/api/agent-controller/code/active-runs", project).await
}

pub(crate) async fn stop_session(project: &str, session_id: &str) -> Result<(), ApiError> {
    project_header(project)?;
    post_bare_for_project::<serde::de::IgnoredAny>(&format!(
        "/api/agent-controller/code/sessions/{}/abort",
        encode(session_id)
    ), Some(project))
    .await
    .map(|_| ())
}

pub(crate) fn feed_path(id: &str) -> String {
    format!("{}/feed-events", project_path(id))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateSession<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_project_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_work_item_id: Option<&'a str>,
    session_id: &'a str,
    thread_id: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatedSession {
    pub(crate) session_id: String,
    pub(crate) thread_id: String,
}

const CREATE_SESSION_PATH: &str = "/api/agent-controller/code/sessions";

pub(crate) async fn create_session(
    project: &str,
    session_id: &str,
    thread_id: &str,
    resource_id: Option<&str>,
    factory_project_id: Option<&str>,
    factory_work_item_id: Option<&str>,
) -> Result<CreatedSession, ApiError> {
    post_project(
        CREATE_SESSION_PATH,
        project,
        &CreateSession {
            resource_id,
            factory_project_id,
            factory_work_item_id,
            session_id,
            thread_id,
        },
    )
    .await
}

#[cfg(test)]
mod create_session_tests {
    use super::{CREATE_SESSION_PATH, CreateSession};

    #[test]
    fn create_session_request_keeps_account_resource_and_factory_project_separate() {
        let request = CreateSession {
            resource_id: Some("account-user"),
            factory_project_id: Some("factory-project"),
            factory_work_item_id: Some("factory-card"),
            session_id: "draft-session",
            thread_id: "draft-thread",
        };

        assert_eq!(CREATE_SESSION_PATH, "/api/agent-controller/code/sessions");
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "resourceId": "account-user",
                "factoryProjectId": "factory-project",
                "factoryWorkItemId": "factory-card",
                "sessionId": "draft-session",
                "threadId": "draft-thread"
            })
        );
    }

    #[test]
    fn create_session_request_omits_optional_workspace_associations() {
        let request = CreateSession {
            resource_id: None,
            factory_project_id: None,
            factory_work_item_id: None,
            session_id: "draft-session",
            thread_id: "draft-thread",
        };

        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "sessionId": "draft-session",
                "threadId": "draft-thread"
            })
        );
    }
}
