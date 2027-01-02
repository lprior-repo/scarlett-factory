use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::http::StatusCode;
use scarlett_runtime::api_runs::versions;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ApiError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifest {
    pub version: u64,
    pub cwd: String,
    pub target: ManifestTarget,
    pub workflows: BTreeMap<String, ManifestWorkflow>,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub goal: Option<ManifestGoal>,
    pub git: Option<ManifestGitContext>,
    pub args: Option<ManifestArgs>,
    pub configs: Option<Vec<ManifestConfig>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestGitContext {
    pub origin_url: String,
    pub branch: String,
    pub sha: Option<String>,
    pub dirty: ManifestDirtyStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestDirtyStatus {
    Clean,
    Dirty,
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestArgs {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub environment: Option<String>,
    pub verbose: Option<bool>,
    pub dry_run: Option<bool>,
    pub auto_approve: Option<bool>,
    pub preserve_sandbox: Option<bool>,
    pub label: Option<Vec<String>>,
    pub input: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestConfig {
    #[serde(rename = "type")]
    pub kind: ManifestConfigKind,
    pub path: Option<String>,
    pub source: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestConfigKind {
    Project,
    User,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestTarget {
    pub path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestWorkflow {
    pub source: String,
    pub config: Option<ManifestWorkflowConfig>,
    #[serde(default)]
    pub files: BTreeMap<String, ManifestFileEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestWorkflowConfig {
    pub path: String,
    pub source: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFileEntry {
    pub content: String,
    #[serde(rename = "ref")]
    pub reference: ManifestFileRef,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFileRef {
    #[serde(rename = "type")]
    pub kind: ManifestFileRefKind,
    pub original: String,
    pub from: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestFileRefKind {
    FileInline,
    Import,
    Dockerfile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestGoal {
    #[serde(rename = "type")]
    pub kind: ManifestGoalKind,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestGoalKind {
    Value,
    File,
    Graph,
}

#[derive(Serialize)]
pub struct WorkflowDiagnostic {
    pub rule: String,
    pub severity: &'static str,
    pub message: String,
    pub node_id: Option<String>,
    pub edge: Option<[String; 2]>,
    pub fix: Option<String>,
    pub source_path: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub span_start: Option<i64>,
    pub span_len: Option<i64>,
    pub related: Vec<Value>,
}

#[derive(Serialize)]
pub struct PreflightWorkflowSummary {
    pub name: String,
    pub graph_path: Option<String>,
    pub nodes: usize,
    pub edges: usize,
    pub goal: String,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

#[derive(Serialize)]
pub struct ValidateResponse {
    pub ok: bool,
    pub workflow: PreflightWorkflowSummary,
}

#[derive(Serialize)]
pub struct PreflightResponse {
    pub ok: bool,
    pub workflow: PreflightWorkflowSummary,
    pub checks: PreflightCheckReport,
}

#[derive(Serialize)]
pub struct PreflightCheckReport {
    pub title: &'static str,
    pub sections: Vec<PreflightSection>,
}

#[derive(Serialize)]
pub struct PreflightSection {
    pub title: &'static str,
    pub checks: Vec<PreflightCheck>,
}

#[derive(Serialize)]
pub struct PreflightCheck {
    pub name: &'static str,
    pub status: &'static str,
    pub summary: String,
    pub details: Vec<PreflightDetail>,
    pub remediation: Option<String>,
}

#[derive(Serialize)]
pub struct PreflightDetail {
    pub text: String,
    pub warn: bool,
}

pub fn is_dot_source(path: &str, source: &str) -> bool {
    let extension_dot = path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("run_api")
            || extension.eq_ignore_ascii_case("dot")
            || extension.eq_ignore_ascii_case("gv")
    });
    let trimmed = source.trim_start();
    extension_dot
        || trimmed.starts_with("digraph ")
        || trimmed.starts_with("graph ")
        || trimmed.starts_with("strict digraph ")
        || trimmed.starts_with("strict graph ")
}

pub fn manifest_graph_path(manifest: &RunManifest) -> String {
    if std::path::Path::new(&manifest.target.path).is_absolute() {
        manifest.target.path.clone()
    } else {
        format!(
            "{}/{}",
            manifest.cwd.trim_end_matches('/'),
            manifest.target.path
        )
    }
}

pub fn manifest_summary(
    manifest: &RunManifest,
) -> Result<(PreflightWorkflowSummary, scarlett_flow::CheckedGraph), ApiError> {
    let workflow = manifest
        .workflows
        .get(&manifest.target.path)
        .ok_or_else(|| {
            ApiError::without_code(
                StatusCode::BAD_REQUEST,
                format!(
                    "workflow `{}` is not present in the manifest",
                    manifest.target.path
                ),
            )
        })?;
    if is_dot_source(&manifest.target.path, &workflow.source) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "dot_source_unsupported",
            "DOT workflow source is not supported; use Scarlett YAML",
        ));
    }
    let graph = scarlett_flow::yaml::load(&workflow.source)
        .map_err(|_| ApiError::without_code(StatusCode::BAD_REQUEST, "Validation failed"))?;
    let name = versions::workflow_name(&manifest.target.path, &workflow.source);
    let goal = manifest
        .goal
        .as_ref()
        .map(|goal| goal.text.clone())
        .unwrap_or_else(|| name.clone());
    let native = graph.graph();
    let diagnostics = graph
        .warnings()
        .iter()
        .map(|issue| {
            let node_id = issue.node.map(|node| {
                native
                    .nodes
                    .get(node.as_usize())
                    .map(|found| found.name.clone())
                    .unwrap_or_else(|| node.get().to_string())
            });
            WorkflowDiagnostic {
                rule: issue.code.to_owned(),
                severity: "warning",
                message: issue.code.to_owned(),
                node_id,
                edge: None,
                fix: None,
                source_path: Some(manifest.target.path.clone()),
                line: None,
                column: None,
                span_start: None,
                span_len: None,
                related: Vec::new(),
            }
        })
        .collect();
    Ok((
        PreflightWorkflowSummary {
            name,
            graph_path: Some(manifest_graph_path(manifest)),
            nodes: native.nodes.len(),
            edges: native.edges.len(),
            goal,
            diagnostics,
        },
        graph,
    ))
}

pub fn parse_manifest(body: &Bytes) -> Result<RunManifest, ApiError> {
    match serde_json::from_slice::<RunManifest>(body) {
        Ok(manifest) => Ok(manifest),
        Err(error) => {
            if let Err(malformed) = serde_json::from_slice::<serde::de::IgnoredAny>(body) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    malformed.to_string(),
                ));
            }
            Err(ApiError::without_code(
                StatusCode::BAD_REQUEST,
                error.to_string(),
            ))
        }
    }
}
