use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::de::DeserializeOwned;

const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'~')
    .remove(b'.');

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub message: String,
    pub request_id: Option<String>,
}

impl ApiError {
    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            status: None,
            message: message.into(),
            request_id: None,
        }
    }

    pub fn unavailable(&self) -> bool {
        matches!(self.status, Some(404 | 501))
    }

    pub fn forbidden(&self) -> bool {
        matches!(self.status, Some(401 | 403))
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(status) => write!(f, "HTTP {status}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ApiError {}

pub fn encode(value: &str) -> String {
    utf8_percent_encode(value, COMPONENT).to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Api {
    project_id: String,
}

impl Api {
    pub fn new(project_id: String) -> Self {
        Self { project_id }
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn run(&self, run_id: String) -> ProjectRun {
        ProjectRun {
            project_id: self.project_id.clone(),
            run_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRun {
    project_id: String,
    run_id: String,
}

impl ProjectRun {
    pub fn api(&self) -> Api {
        Api::new(self.project_id.clone())
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    fn base(&self) -> String {
        format!("/api/v1/runs/{}", encode(&self.run_id))
    }

    fn with_query(&self, suffix: &str, query: &[(&str, String)]) -> String {
        let mut url = self.base();
        if !suffix.is_empty() {
            url.push('/');
            url.push_str(suffix);
        }
        let mut separator = '?';
        for (key, value) in query {
            url.push(separator);
            url.push_str(&encode(key));
            url.push('=');
            url.push_str(&encode(value));
            separator = '&';
        }
        url
    }

    pub fn web_path(&self, project_id: &str, suffix: &str) -> String {
        let suffix = if suffix.is_empty() {
            String::new()
        } else {
            format!("/{}", encode(suffix))
        };
        format!(
            "/dioxus/factories/{}/runs/{}{suffix}",
            encode(project_id),
            encode(&self.run_id)
        )
    }

    pub fn attach_url(&self, after: u64) -> String {
        self.with_query("attach", &[("after", after.to_string())])
    }

    pub fn artifact_download(&self) -> String {
        self.with_query("artifacts/download", &[])
    }

    pub fn stage_artifact_download(&self, stage_id: &str, path: &str, retry: u32) -> String {
        self.with_query(
            &format!("stages/{}/artifacts/download", encode(stage_id)),
            &[("filename", path.to_owned()), ("retry", retry.to_string())],
        )
    }

    async fn send(&self, url: String, accept: &str) -> Result<gloo_net::http::Response, ApiError> {
        gloo_net::http::Request::get(&url)
            .header("accept", accept)
            .header("X-Scarlett-Project", &self.project_id)
            .send()
            .await
            .map_err(|error| ApiError::transport(error.to_string()))
    }

    async fn json<T: DeserializeOwned>(&self, url: String) -> Result<T, ApiError> {
        decode(self.send(url, "application/json").await?).await
    }

    async fn text(&self, url: String, accept: &str) -> Result<String, ApiError> {
        let response = self.send(url, accept).await?;
        if !response.ok() {
            return Err(error(response).await);
        }
        response
            .text()
            .await
            .map_err(|error| ApiError::transport(error.to_string()))
    }

    pub async fn run(&self) -> Result<Run, ApiError> {
        self.json(self.base()).await
    }

    pub async fn stages(&self) -> Result<Vec<Stage>, ApiError> {
        Ok(self
            .json::<Page<Stage>>(self.with_query("stages", &[]))
            .await?
            .data)
    }

    pub async fn commits(&self) -> Result<Vec<Commit>, ApiError> {
        Ok(self
            .json::<Page<Commit>>(self.with_query("commits", &[("limit", "100".to_owned())]))
            .await?
            .data)
    }

    pub async fn files(&self, selection: &Selection) -> Result<FilesPage, ApiError> {
        let query = match selection {
            Selection::Scope(scope) => vec![("scope", scope.as_str().to_owned())],
            Selection::Range(from, to) => vec![("from_sha", from.clone()), ("to_sha", to.clone())],
        };
        self.json(self.with_query("files", &query)).await
    }

    pub async fn artifacts(&self) -> Result<Vec<Artifact>, ApiError> {
        Ok(self
            .json::<ArtifactList>(self.with_query("artifacts", &[]))
            .await?
            .data)
    }

    pub async fn bytes(&self, url: String) -> Result<Vec<u8>, ApiError> {
        let response = self.send(url, "*/*").await?;
        if !response.ok() {
            return Err(error(response).await);
        }
        response
            .binary()
            .await
            .map_err(|error| ApiError::transport(error.to_string()))
    }

    pub async fn logs(&self) -> Result<Option<String>, ApiError> {
        nullable(self.text(self.with_query("logs", &[]), "text/plain").await)
    }

    pub async fn source(&self) -> Result<Option<String>, ApiError> {
        nullable(
            self.text(self.with_query("graph/source", &[]), "text/yaml")
                .await,
        )
    }

    pub async fn events(&self, after: u64) -> Result<StreamPage, ApiError> {
        self.json(self.with_query(
            "events",
            &[("limit", "1000".to_owned()), ("after", after.to_string())],
        ))
        .await
    }

    pub async fn settings(&self) -> Result<serde_json::Value, ApiError> {
        self.json(self.with_query("settings", &[])).await
    }
}

fn nullable<T>(result: Result<T, ApiError>) -> Result<Option<T>, ApiError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.unavailable() => Ok(None),
        Err(error) => Err(error),
    }
}

async fn decode<T: DeserializeOwned>(response: gloo_net::http::Response) -> Result<T, ApiError> {
    if !response.ok() {
        return Err(error(response).await);
    }
    response
        .json()
        .await
        .map_err(|error| ApiError::transport(error.to_string()))
}

async fn error(response: gloo_net::http::Response) -> ApiError {
    let status = response.status();
    let request_id = response.headers().get("x-request-id");
    let body = response.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(&body).ok();
    let message = parsed
        .as_ref()
        .and_then(|body| {
            body.get("message")
                .or_else(|| body.get("error"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    body.get("errors")
                        .and_then(serde_json::Value::as_array)
                        .and_then(|errors| errors.first())
                        .and_then(|error| error.get("detail").or_else(|| error.get("message")))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
        })
        .unwrap_or_else(|| {
            if body.is_empty() {
                format!("Factory returned HTTP {status}")
            } else {
                body.clone()
            }
        });
    let request_id = request_id.or_else(|| {
        parsed.as_ref().and_then(|body| {
            body.get("request_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    body.get("error")
                        .and_then(serde_json::Value::as_object)
                        .and_then(|error| error.get("request_id"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .or_else(|| {
                    body.get("errors")
                        .and_then(serde_json::Value::as_array)
                        .and_then(|errors| errors.first())
                        .and_then(|error| error.get("request_id"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
        })
    });
    ApiError {
        status: Some(status),
        message,
        request_id,
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Run {
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub timestamps: Timestamps,
}

impl Run {
    pub fn running(&self) -> bool {
        self.lifecycle.status.kind == "running"
    }

    pub fn status(&self) -> &str {
        &self.lifecycle.status.kind
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Lifecycle {
    pub status: Status,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Status {
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub struct Timestamps {
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Page<T> {
    pub data: Vec<T>,
    #[serde(default)]
    pub meta: PageMeta,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct PageMeta {
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct ArtifactList {
    pub data: Vec<Artifact>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Commit {
    pub sha: String,
    pub short_sha: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub parents: Vec<CommitParent>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct CommitParent {
    pub sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Scope(Scope),
    Range(String, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Uncommitted,
    Committed,
}

impl Scope {
    pub const ALL: [Self; 3] = [Self::All, Self::Uncommitted, Self::Committed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Uncommitted => "uncommitted",
            Self::Committed => "committed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All changes",
            Self::Uncommitted => "Uncommitted",
            Self::Committed => "Committed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::All),
            "uncommitted" => Some(Self::Uncommitted),
            "committed" => Some(Self::Committed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct FilesPage {
    pub data: Vec<FileDiff>,
    pub meta: FilesMeta,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct FileDiff {
    pub old_file: DiffFile,
    pub new_file: DiffFile,
    pub change_kind: Option<String>,
    pub unified_patch: Option<String>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub truncated: bool,
    pub truncation_reason: Option<String>,
}

impl FileDiff {
    pub fn path(&self) -> &str {
        if self.new_file.name.is_empty() {
            &self.old_file.name
        } else {
            &self.new_file.name
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct DiffFile {
    pub name: String,
    pub contents: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct FilesMeta {
    pub source: String,
    pub scope: String,
    #[serde(default)]
    pub truncated: bool,
    pub total_changed: u64,
    pub stats: DiffStats,
    pub to_sha: Option<String>,
    pub to_sha_committed_at: Option<String>,
    #[serde(default)]
    pub degraded: bool,
    pub degraded_reason: Option<String>,
    #[serde(default)]
    pub files_omitted_by_budget: u64,
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct DiffStats {
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Artifact {
    pub stage_id: String,
    pub node_slug: String,
    pub retry: u32,
    pub relative_path: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Stage {
    pub id: String,
    pub name: String,
    pub handler: String,
    pub status: String,
    pub node_id: String,
    pub visit: u32,
    pub wall_time_ms: Option<u64>,
    pub started_at: Option<String>,
    #[serde(default)]
    pub usage: serde_json::Value,
}

impl Stage {
    pub fn label(&self) -> String {
        if self.visit > 1 {
            format!("{}@{}", self.name, self.visit)
        } else {
            self.name.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct StreamItem {
    #[serde(default)]
    pub run_id: String,
    pub stream_seq: u64,
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub recorded_at: u64,
    #[serde(default)]
    pub item: serde_json::Value,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct StreamPage {
    pub data: Vec<StreamItem>,
    pub meta: PageMeta,
    pub event_contract_version: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_urls_encode_ids_and_keep_project_out_of_queries() {
        let run = Api::new("factory / one".to_owned()).run("run/1".to_owned());
        assert_eq!(run.with_query("logs", &[]), "/api/v1/runs/run%2F1/logs");
        assert_eq!(run.attach_url(42), "/api/v1/runs/run%2F1/attach?after=42");
        assert_eq!(
            run.with_query("graph/source", &[]),
            "/api/v1/runs/run%2F1/graph/source"
        );
        assert_eq!(
            run.stage_artifact_download("stage/1", "a b.txt", 2),
            "/api/v1/runs/run%2F1/stages/stage%2F1/artifacts/download?filename=a%20b.txt&retry=2"
        );
        assert_eq!(
            run.web_path("factory / one", "logs"),
            "/dioxus/factories/factory%20%2F%20one/runs/run%2F1/logs"
        );
    }

    #[test]
    fn unavailable_and_forbidden_match_api_statuses() {
        let unavailable = ApiError {
            status: Some(404),
            message: String::new(),
            request_id: None,
        };
        assert!(unavailable.unavailable());
        assert!(!unavailable.forbidden());
        assert!(
            ApiError {
                status: Some(403),
                message: String::new(),
                request_id: None
            }
            .forbidden()
        );
        assert!(!ApiError::transport("offline").unavailable());
    }

    #[test]
    fn stream_items_require_the_wire_envelope() {
        let item: StreamItem = serde_json::from_value(serde_json::json!({
            "run_id":"run","stream_seq":1,"kind":"petri","id":"event","recorded_at":1000,"item":{}
        }))
        .unwrap();
        assert_eq!(item.recorded_at, 1000);
        assert!(serde_json::from_value::<StreamItem>(serde_json::json!({"stream_seq":1})).is_err());
    }

    #[test]
    fn wire_models_accept_artifact_stage_and_file_response_shapes() {
        let artifacts: ArtifactList = serde_json::from_value(serde_json::json!({"data":[{"stage_id":"s","node_slug":"build","retry":1,"relative_path":"out/a","size":4}]})).unwrap();
        assert_eq!(artifacts.data[0].size, 4);
        let stages: Page<Stage> = serde_json::from_value(serde_json::json!({"data":[{"id":"build@1","name":"Build","handler":"command","status":"running","node_id":"build","visit":1,"usage":{"tokens":{}}}],"meta":{"has_more":false}})).unwrap();
        assert_eq!(stages.data[0].handler, "command");
        let files: FilesPage = serde_json::from_value(serde_json::json!({"data":[],"meta":{"source":"sandbox","scope":"committed","truncated":false,"total_changed":0,"stats":{"additions":0,"deletions":0}}})).unwrap();
        assert_eq!(files.meta.scope, "committed");
    }

    #[test]
    fn selections_never_mix_scope_and_commit_range() {
        let run = Api::new("p".to_owned()).run("r".to_owned());
        assert_eq!(
            run.with_query("files", &[("scope", Scope::Committed.as_str().to_owned())]),
            "/api/v1/runs/r/files?scope=committed"
        );
        assert_eq!(
            run.with_query(
                "files",
                &[("from_sha", "a".to_owned()), ("to_sha", "b".to_owned())]
            ),
            "/api/v1/runs/r/files?from_sha=a&to_sha=b"
        );
    }
}
