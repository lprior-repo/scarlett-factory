use std::{collections::BTreeMap, fmt, str::FromStr};

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::{
    api::{ApiError, encode, get_for_project},
    ui::{Failure, Problem},
};

pub(super) const PAGE_SIZE: u32 = 50;
pub(super) const WORKFLOWS: &str = "/api/workflows";

#[derive(Clone, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(try_from = "String")]
pub(crate) struct WorkflowSegment(pub(crate) String);

impl WorkflowSegment {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn api_path(&self) -> String {
        encode(&self.0).to_string()
    }
}

impl fmt::Display for WorkflowSegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let encoded = encode(&self.0).to_string();
        fmt::Display::fmt(&encode(&encoded), f)
    }
}

impl FromStr for WorkflowSegment {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        percent_encoding::percent_decode_str(value)
            .decode_utf8()
            .map_err(|_| "Workflow and run IDs must be valid UTF-8")?
            .into_owned()
            .try_into()
    }
}

impl TryFrom<String> for WorkflowSegment {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || value.contains('\0') {
            return Err("Workflow and run IDs must be nonempty and contain no NULs");
        }
        Ok(Self(value))
    }
}

#[derive(Deserialize)]
pub(super) struct Workflow {
    pub(super) name: String,
}

pub(super) async fn workflows(
    project: &str,
) -> Result<BTreeMap<WorkflowSegment, Workflow>, ApiError> {
    get_for_project("/api/workflows?partial=true", Some(project)).await
}

#[derive(Debug)]
pub(super) enum RunReadError {
    Request(ApiError),
    ScopeMismatch,
}

impl From<ApiError> for RunReadError {
    fn from(error: ApiError) -> Self {
        Self::Request(error)
    }
}

impl Failure for RunReadError {
    fn problem(&self) -> Problem {
        match self {
            Self::Request(error) => error.problem(),
            Self::ScopeMismatch => Problem::Failed,
        }
    }
}

impl fmt::Display for RunReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => fmt::Display::fmt(error, f),
            Self::ScopeMismatch => {
                f.write_str("Factory returned data for a different workflow or run")
            }
        }
    }
}

#[derive(Deserialize)]
pub(super) struct RunPage {
    pub(super) runs: Vec<RunSummary>,
    pub(super) total: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunSummary {
    workflow_name: WorkflowSegment,
    pub(super) run_id: WorkflowSegment,
    pub(super) created_at: Option<String>,
    pub(super) updated_at: Option<String>,
    pub(super) snapshot: SummarySnapshot,
}

#[derive(Deserialize)]
pub(super) struct SummarySnapshot {
    pub(super) status: Option<String>,
}

fn runs_path(workflow_id: &WorkflowSegment) -> String {
    format!("{WORKFLOWS}/{}/runs", workflow_id.api_path())
}

pub(super) async fn run_page(
    workflow_id: &WorkflowSegment,
    page: u32,
    project: &str,
) -> Result<RunPage, RunReadError> {
    let path = format!(
        "{}?summary=true&page={page}&perPage={PAGE_SIZE}",
        runs_path(workflow_id)
    );
    let response: RunPage = get_for_project(&path, Some(project)).await?;
    if response
        .runs
        .iter()
        .any(|run| run.workflow_name != *workflow_id)
    {
        return Err(RunReadError::ScopeMismatch);
    }
    Ok(response)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunDetail {
    pub(super) workflow_name: WorkflowSegment,
    pub(super) run_id: WorkflowSegment,
    pub(super) status: Option<String>,
    pub(super) created_at: Option<String>,
    pub(super) updated_at: Option<String>,
    pub(super) resource_id: Option<String>,
    #[serde(default, deserialize_with = "present_json")]
    pub(super) result: Option<Value>,
    pub(super) error: Option<Value>,
    #[serde(default, deserialize_with = "present_json")]
    pub(super) payload: Option<Value>,
    pub(super) steps: Option<Value>,
}

fn present_json<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

pub(super) fn detail_path(workflow_id: &WorkflowSegment, run_id: &WorkflowSegment) -> String {
    format!("{}/{}", runs_path(workflow_id), run_id.api_path())
}

fn scoped_detail(
    response: Result<RunDetail, ApiError>,
    workflow_id: &WorkflowSegment,
    run_id: &WorkflowSegment,
) -> Result<Option<RunDetail>, RunReadError> {
    match response {
        Ok(detail) if detail.workflow_name == *workflow_id && detail.run_id == *run_id => {
            Ok(Some(detail))
        }
        Ok(_) => Err(RunReadError::ScopeMismatch),
        Err(ApiError::Http { status: 404, .. }) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn run_detail(
    workflow_id: &WorkflowSegment,
    run_id: &WorkflowSegment,
    project: &str,
) -> Result<Option<RunDetail>, RunReadError> {
    scoped_detail(
        get_for_project(&detail_path(workflow_id, run_id), Some(project)).await,
        workflow_id,
        run_id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_list_decodes_empty_and_summary_rows() -> Result<(), Box<dyn std::error::Error>> {
        let empty: RunPage = serde_json::from_str(r#"{"runs":[],"total":0}"#)?;
        assert!(empty.runs.is_empty());
        assert_eq!(empty.total, 0);
        let page: RunPage = serde_json::from_str(
            r#"{
                "runs":[{"workflowName":"code-agent-input-processor","runId":"batch/build",
                "createdAt":"2026-11-01T01:20:00.000Z","updatedAt":null,"storageVersion":2,
                "snapshot":{"status":"failed","timestamp":1793496000000}}],"total":72
            }"#,
        )?;
        let [run] = page.runs.as_slice() else {
            return Err(format!("expected one run summary, got {}", page.runs.len()).into());
        };
        assert_eq!(page.total, 72);
        assert_eq!(run.run_id.as_str(), "batch/build");
        assert_eq!(run.snapshot.status.as_deref(), Some("failed"));
        assert_eq!(run.created_at.as_deref(), Some("2026-11-01T01:20:00.000Z"));
        assert_eq!(run.updated_at, None);
        Ok(())
    }

    #[test]
    fn workflow_detail_uses_uri_segments_and_retains_recorded_success_and_failure() -> Result<(), Box<dyn std::error::Error>> {
        let workflow = "code-agent-input-processor".parse()?;
        let run = WorkflowSegment::try_from("batch/build%2F#?".to_owned())?;
        assert_eq!(
            detail_path(&workflow, &run),
            "/api/workflows/code-agent-input-processor/runs/batch%2Fbuild%252F%23%3F"
        );
        let success = serde_json::from_str(
            r#"{
                "workflowName":"code-agent-input-processor","runId":"batch/build%2F#?",
                "status":"success","createdAt":"2026-11-01T01:20:00.000Z","updatedAt":"2026-11-01T01:20:01.500Z",
                "resourceId":"runner","payload":null,"result":{"build":"passed"},"error":null,
                "steps":{"check":{"status":"success","output":{"count":42}}}
            }"#,
        )?;
        let detail = scoped_detail(Ok(success), &workflow, &run).map_err(|error| error.to_string())?
            .ok_or("expected a visible workflow run")?;
        assert_eq!(detail.status.as_deref(), Some("success"));
        assert_eq!(detail.result, Some(serde_json::json!({"build":"passed"})));
        assert_eq!(detail.error, None);
        assert_eq!(
            detail.updated_at.as_deref(),
            Some("2026-11-01T01:20:01.500Z")
        );
        assert_eq!(detail.payload, Some(Value::Null));
        assert_eq!(
            detail.steps,
            Some(serde_json::json!({"check":{"status":"success","output":{"count":42}}}))
        );

        let failure = serde_json::from_str(
            r#"{
                "workflowName":"code-agent-input-processor","runId":"batch/build%2F#?",
                "status":"failed","error":{"message":"Build failed","details":{"exitCode":7}}
            }"#,
        )?;
        let detail = scoped_detail(Ok(failure), &workflow, &run).map_err(|error| error.to_string())?
            .ok_or("expected a visible workflow run")?;
        assert_eq!(detail.status.as_deref(), Some("failed"));
        assert_eq!(detail.result, None);
        assert_eq!(
            detail.error,
            Some(serde_json::json!({"message":"Build failed","details":{"exitCode":7}}))
        );
        Ok(())
    }

    #[test]
    fn workflow_detail_distinguishes_missing_failed_and_mismatched_reads() -> Result<(), Box<dyn std::error::Error>> {
        let workflow = "code-agent-input-processor".parse()?;
        let run = "shared".parse()?;
        let response = |status| {
            Err(ApiError::Http {
                status,
                message: None,
            })
        };
        assert!(matches!(
            scoped_detail(response(404), &workflow, &run),
            Ok(None)
        ));
        assert!(matches!(
            scoped_detail(response(503), &workflow, &run),
            Err(RunReadError::Request(ApiError::Http { status: 503, .. }))
        ));
        for (workflow_name, run_id) in [
            ("code-agent-output-processor", "shared"),
            ("code-agent-input-processor", "other"),
        ] {
            let detail = serde_json::from_value(serde_json::json!({
                "workflowName":workflow_name,"runId":run_id,"status":"success","result":{"ok":true}
            }))?;
            assert!(matches!(
                scoped_detail(Ok(detail), &workflow, &run),
                Err(RunReadError::ScopeMismatch)
            ));
        }
        Ok(())
    }
}
