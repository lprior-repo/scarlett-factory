use axum::{
    body::Body,
    http::HeaderMap,
    response::Response,
};
use serde_json::{Value, json};

use super::factory_mastra_api_workflow_stream::{frame, respond};

pub(super) fn terminal_resume_stream(
    workflow_id: &str,
    run_id: &str,
    status: &str,
    headers: &HeaderMap,
) -> Response {
    let message = "This workflow run was not suspended";
    let events = [
        json!({"type":"workflow-start","runId":run_id,"from":"WORKFLOW","payload":{"workflowId":workflow_id}}).to_string(),
        json!({
            "type":"workflow-finish",
            "runId":run_id,
            "from":"WORKFLOW",
            "payload": {
                "workflowStatus":"failed",
                "metadata": {
                    "errorMessage":message,
                    "error": {
                        "message":message,
                        "domain":"MASTRA_WORKFLOW",
                        "category":"USER",
                        "code":"WORKFLOW_RUN_NOT_SUSPENDED",
                        "details":{"workflowId":workflow_id,"runId":run_id,"status":status}
                    }
                },
                "output":{"usage":{}}
            }
        }).to_string(),
    ];
    respond(Body::from(frame(&events)), headers)
}
