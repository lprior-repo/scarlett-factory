use std::{collections::BTreeMap, future::Future, pin::Pin};

use gloo_net::http::Request;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub type ClientFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError {
    pub status: u16,
    pub message: String,
    pub route: Option<&'static str>,
}

impl ClientError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            route: None,
        }
    }

    pub fn at(mut self, route: &'static str) -> Self {
        self.route = Some(route);
        self
    }

    pub fn state(&self) -> &'static str {
        match self.status {
            401 => "Not signed in",
            403 => "Forbidden",
            404 => "Route not mounted",
            _ => "Request failed",
        }
    }
}

pub const SERVER_SETTINGS_ROUTE: &str = "GET /api/v1/settings";
pub const SYSTEM_INFO_ROUTE: &str = "GET /api/v1/system/info";
pub const SYSTEM_RESOURCES_ROUTE: &str = "GET /api/v1/system/resources";
pub const INTEGRATIONS_ROUTE: &str = "GET /api/v1/system/integrations";
pub const PROVIDERS_ROUTE: &str = "GET /api/v1/providers";
pub const MODELS_ROUTE: &str = "GET /api/v1/models";
pub const MODEL_TEST_ROUTE: &str = "POST /api/v1/models/{id}/test";
pub const ATTACH_ROUTE: &str = "GET /api/v1/attach";

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.status)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessProbe {
    pub authenticated: bool,
    pub project_listed: bool,
    pub project_readable: bool,
}

pub const PROJECTS_ROUTE: &str = "GET /web/factory/projects";
pub const PROJECT_ROUTE: &str = "GET /web/factory/projects/{id}";

#[derive(Deserialize)]
struct ProjectListResponse {
    projects: Vec<ProjectEntry>,
}

#[derive(Deserialize)]
struct ProjectEntry {
    id: String,
}

pub trait PlatformClient {
    fn access(&self, project_id: &str) -> ClientFuture<'_, Result<AccessProbe, ClientError>>;

    fn server_settings(
        &self,
        project_id: &str,
    ) -> ClientFuture<'_, Result<ServerSettings, ClientError>>;
    fn system_info(&self, project_id: &str) -> ClientFuture<'_, Result<SystemInfo, ClientError>>;
    fn system_resources(
        &self,
        project_id: &str,
    ) -> ClientFuture<'_, Result<SystemResources, ClientError>>;
    fn integrations(
        &self,
        project_id: &str,
    ) -> ClientFuture<'_, Result<Vec<Integration>, ClientError>>;
    fn providers(&self, project_id: &str) -> ClientFuture<'_, Result<Vec<Provider>, ClientError>>;
    fn models(
        &self,
        project_id: &str,
        provider: &str,
        query: &str,
    ) -> ClientFuture<'_, Result<Vec<Model>, ClientError>>;
    fn test_model(
        &self,
        project_id: &str,
        provider: &str,
        id: &str,
    ) -> ClientFuture<'_, Result<ProbeReport, ClientError>>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HttpPlatformClient;

impl PlatformClient for HttpPlatformClient {
    fn access(&self, project_id: &str) -> ClientFuture<'_, Result<AccessProbe, ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move { probe_access(&project_id).await })
    }

    fn server_settings(
        &self,
        project_id: &str,
    ) -> ClientFuture<'_, Result<ServerSettings, ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move {
            get("/api/v1/settings", &project_id)
                .await
                .map_err(|error| error.at(SERVER_SETTINGS_ROUTE))
        })
    }

    fn system_info(&self, project_id: &str) -> ClientFuture<'_, Result<SystemInfo, ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move {
            get("/api/v1/system/info", &project_id)
                .await
                .map_err(|error| error.at(SYSTEM_INFO_ROUTE))
        })
    }

    fn system_resources(
        &self,
        project_id: &str,
    ) -> ClientFuture<'_, Result<SystemResources, ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move {
            get("/api/v1/system/resources", &project_id)
                .await
                .map_err(|error| error.at(SYSTEM_RESOURCES_ROUTE))
        })
    }

    fn integrations(
        &self,
        project_id: &str,
    ) -> ClientFuture<'_, Result<Vec<Integration>, ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move {
            Ok(
                get::<IntegrationsResponse>("/api/v1/system/integrations", &project_id)
                    .await
                    .map_err(|error| error.at(INTEGRATIONS_ROUTE))?
                    .data,
            )
        })
    }

    fn providers(&self, project_id: &str) -> ClientFuture<'_, Result<Vec<Provider>, ClientError>> {
        let project_id = project_id.to_owned();
        Box::pin(async move {
            Ok(get::<ProviderList>("/api/v1/providers", &project_id)
                .await
                .map_err(|error| error.at(PROVIDERS_ROUTE))?
                .data)
        })
    }

    fn models(
        &self,
        project_id: &str,
        provider: &str,
        query: &str,
    ) -> ClientFuture<'_, Result<Vec<Model>, ClientError>> {
        let project_id = project_id.to_owned();
        let provider = provider.to_owned();
        let query = query.to_owned();
        Box::pin(async move {
            let mut rows = Vec::new();
            let mut offset = 0_u64;
            loop {
                let url = models_url(&provider, &query, offset);
                let page = get::<ModelPage>(&url, &project_id)
                    .await
                    .map_err(|error| error.at(MODELS_ROUTE))?;
                let count = page.data.len() as u64;
                rows.extend(page.data);
                if !page.meta.has_more || count == 0 {
                    break;
                }
                offset += count;
            }
            Ok(rows)
        })
    }

    fn test_model(
        &self,
        project_id: &str,
        provider: &str,
        id: &str,
    ) -> ClientFuture<'_, Result<ProbeReport, ClientError>> {
        let project_id = project_id.to_owned();
        let url = format!(
            "/api/v1/models/{}/test?provider={}",
            encode(id),
            encode(provider)
        );
        Box::pin(async move {
            let project_id = required_project(Some(&project_id))?;
            let response = Request::post(&url)
                .header("accept", "application/json")
                .header(PROJECT_HEADER, project_id)
                .send()
                .await
                .map_err(transport_error)
                .map_err(|error| error.at(MODEL_TEST_ROUTE))?;
            decode(response)
                .await
                .map_err(|error| error.at(MODEL_TEST_ROUTE))
        })
    }
}

pub const PROJECT_HEADER: &str = "X-Scarlett-Project";

fn models_url(provider: &str, query: &str, offset: u64) -> String {
    format!(
        "/api/v1/models?provider={}&query={}&page[limit]=100&page[offset]={offset}",
        encode(provider),
        encode(query)
    )
}

async fn probe_access(project_id: &str) -> Result<AccessProbe, ClientError> {
    let required = required_project(Some(project_id))?;
    let listed = match get::<ProjectListResponse>("/web/factory/projects", required).await {
        Ok(list) => list.projects.iter().any(|project| project.id == required),
        Err(error) if error.status == 401 || error.status == 403 => {
            return Err(error.at(PROJECTS_ROUTE));
        }
        Err(error) => return Err(error.at(PROJECTS_ROUTE)),
    };
    if !listed {
        return Ok(AccessProbe {
            authenticated: true,
            project_listed: false,
            project_readable: false,
        });
    }
    match get::<serde_json::Value>(
        &format!("/web/factory/projects/{}", encode(required)),
        required,
    )
    .await
    {
        Ok(_) => Ok(AccessProbe {
            authenticated: true,
            project_listed: true,
            project_readable: true,
        }),
        Err(error) if error.status == 401 || error.status == 403 => Ok(AccessProbe {
            authenticated: error.status != 401,
            project_listed: true,
            project_readable: false,
        }),
        Err(error) => Err(error.at(PROJECT_ROUTE)),
    }
}

pub fn required_project(project_id: Option<&str>) -> Result<&str, ClientError> {
    project_id
        .filter(|project_id| !project_id.trim().is_empty())
        .ok_or_else(|| ClientError::new(400, "Choose a project before making this request."))
}

pub fn encode_public(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn encode(value: &str) -> String {
    encode_public(value)
}

pub(super) fn transport_error(error: gloo_net::Error) -> ClientError {
    ClientError::new(0, format!("Could not reach the server: {error}"))
}

async fn get<T: DeserializeOwned>(url: &str, project_id: &str) -> Result<T, ClientError> {
    let project_id = required_project(Some(project_id))?;
    let response = Request::get(url)
        .header("accept", "application/json")
        .header(PROJECT_HEADER, project_id)
        .send()
        .await
        .map_err(transport_error)?;
    decode(response).await
}

async fn decode<T: DeserializeOwned>(response: gloo_net::http::Response) -> Result<T, ClientError> {
    if response.ok() {
        return response.json().await.map_err(transport_error);
    }
    Err(response_error(response).await)
}

pub(super) async fn response_error(response: gloo_net::http::Response) -> ClientError {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<ErrorResponse>(&body)
        .ok()
        .and_then(|body| body.errors.into_iter().next())
        .and_then(|error| error.detail)
        .filter(|detail| !detail.is_empty())
        .unwrap_or_else(|| match status {
            401 => "Not signed in".to_owned(),
            403 => "Forbidden".to_owned(),
            _ => format!("Server returned HTTP {status}"),
        });
    ClientError::new(status, detail)
}

#[derive(Debug, Deserialize)]
struct ErrorResponse {
    errors: Vec<ErrorEntry>,
}

#[derive(Debug, Deserialize)]
struct ErrorEntry {
    detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerSettings {
    pub server: ServerNamespace,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerNamespace {
    pub listen: ListenSettings,
    pub api: ApiSettings,
    pub web: WebSettings,
    pub auth: AuthSettings,
    pub sandbox: SandboxSettings,
    pub storage: StorageSettings,
    pub artifacts: ArtifactsSettings,
    pub scheduler: SchedulerSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ListenSettings {
    Tcp { address: String },
    Unix { path: String },
}

impl ListenSettings {
    pub fn badge_and_value(&self) -> (&'static str, &str) {
        match self {
            Self::Tcp { address } => ("tcp", address),
            Self::Unix { path } => ("unix", path),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiSettings {
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebSettings {
    pub enabled: bool,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthSettings {
    #[serde(default)]
    pub methods: Vec<String>,
    pub github: GithubAuthSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubAuthSettings {
    #[serde(default)]
    pub allowed_usernames: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxSettings {
    pub providers: BTreeMap<String, SandboxProviderSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxProviderSettings {
    pub enabled: bool,
    pub plugin: Option<SandboxPluginSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxPluginSettings {
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageSettings {
    pub root: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactsSettings {
    pub prefix: String,
    pub store: ObjectStoreSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ObjectStoreSettings {
    Local {
        root: String,
    },
    S3 {
        bucket: String,
        region: String,
        endpoint: Option<String>,
        path_style: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchedulerSettings {
    pub max_concurrent_runs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemInfo {
    pub version: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub uptime_secs: Option<u64>,
    pub runs: Option<SystemRunCounts>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemRunCounts {
    #[serde(default)]
    pub scheduler_slots_used: u64,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct IntegrationsResponse {
    pub data: Vec<Integration>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Integration {
    pub provider: String,
    pub enabled: bool,
    pub configured: bool,
    pub status: String,
    #[serde(default)]
    pub missing_credentials: Vec<String>,
    pub connection: Option<IntegrationConnection>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IntegrationConnection {
    pub kind: String,
    pub last_error: Option<String>,
}

impl Integration {
    pub fn status_label(&self) -> Option<&'static str> {
        match self.status.as_str() {
            "connected" => Some("Connected"),
            "connecting" => Some("Connecting"),
            "configured" => Some("Configured"),
            "error" => Some("Error"),
            "missing_credentials" => Some("Missing credentials"),
            "disabled" => None,
            _ => Some("Unknown"),
        }
    }

    pub fn detail(&self) -> Option<String> {
        match self.provider.as_str() {
            "github" => self
                .metadata
                .get("slug")
                .map(|value| format!("app: {value}"))
                .or_else(|| {
                    self.metadata
                        .get("app_id")
                        .map(|value| format!("app id: {value}"))
                })
                .or_else(|| {
                    self.metadata
                        .get("strategy")
                        .map(|value| format!("strategy: {value}"))
                })
                .or_else(|| self.missing_detail()),
            "slack" => self
                .connection
                .as_ref()
                .and_then(|connection| connection.last_error.clone())
                .or_else(|| self.missing_detail())
                .or_else(|| {
                    self.metadata
                        .get("default_channel")
                        .map(|value| format!("channel: {value}"))
                })
                .or_else(|| {
                    self.connection
                        .as_ref()
                        .filter(|connection| connection.kind == "socket_mode")
                        .map(|_| "socket mode".to_owned())
                }),
            _ => self.missing_detail(),
        }
    }

    fn missing_detail(&self) -> Option<String> {
        (!self.missing_credentials.is_empty())
            .then(|| format!("missing: {}", self.missing_credentials.join(", ")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemResources {
    pub cpu: CpuResources,
    pub memory: MemoryResources,
    pub disk: DiskResources,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CpuResources {
    pub supported: bool,
    pub unavailable_reason: Option<String>,
    pub usage_percent: Option<f64>,
    pub sample_window_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryResources {
    pub supported: bool,
    pub unavailable_reason: Option<String>,
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub used_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiskResources {
    pub supported: bool,
    pub unavailable_reason: Option<String>,
    pub storage_path: String,
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub used_percent: Option<f64>,
    pub scarlett_managed_bytes: u64,
    pub scarlett_reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct ProviderList {
    data: Vec<Provider>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Provider {
    pub id: String,
    pub display_name: String,
    pub priority: i64,
    pub model_count: u64,
    pub configured: bool,
    pub api_key_url: Option<String>,
    pub expected_secret_name: Option<String>,
}

impl Provider {
    pub fn name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.id
        } else {
            &self.display_name
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct ModelPage {
    data: Vec<Model>,
    meta: PaginationMeta,
}

#[derive(Debug, Clone, Deserialize)]
struct PaginationMeta {
    has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Model {
    pub id: String,
    pub provider: String,
    pub display_name: String,
    pub limits: ModelLimits,
    pub estimated_output_tps: Option<f64>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub small_default: bool,
    pub configured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelLimits {
    pub context_window: u64,
}

impl Model {
    pub fn key(&self) -> String {
        format!("{}\0{}", self.provider, self.id)
    }

    pub fn route(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeReport {
    pub route: Option<String>,
    pub outcome: ProbeOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum ProbeOutcome {
    Passed,
    Failed { error: ProbeError },
    Incorrect { detail: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProbeError {
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelTestState {
    Queued,
    Running,
    Ok,
    Failed(String),
}

pub fn model_test_result(
    model: &Model,
    result: Result<ProbeReport, ClientError>,
) -> ModelTestState {
    match result {
        Err(error) => ModelTestState::Failed(error.to_string()),
        Ok(report) => {
            if let Some(route) = report
                .route
                .as_deref()
                .filter(|route| *route != model.route())
            {
                return ModelTestState::Failed(format!(
                    "Server tested unexpected offering {route}"
                ));
            }
            match report.outcome {
                ProbeOutcome::Passed => ModelTestState::Ok,
                ProbeOutcome::Failed { error } => ModelTestState::Failed(error.message),
                ProbeOutcome::Incorrect { detail } => ModelTestState::Failed(detail),
            }
        }
    }
}

pub fn configured_models(models: &[Model]) -> Vec<Model> {
    models
        .iter()
        .filter(|model| model.configured)
        .cloned()
        .collect()
}

pub fn filter_models(models: &[Model], provider: &str, query: &str) -> Vec<Model> {
    let query = query.to_lowercase();
    configured_models(models)
        .into_iter()
        .filter(|model| provider.is_empty() || model.provider == provider)
        .filter(|model| {
            query.is_empty()
                || format!(
                    "{} {} {} {}",
                    model.provider,
                    model.id,
                    model.display_name,
                    model.aliases.join(" ")
                )
                .to_lowercase()
                .contains(&query)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_list_url_uses_server_filter_and_page_names() {
        assert_eq!(
            models_url("acme", "opus", 0),
            "/api/v1/models?provider=acme&query=opus&page[limit]=100&page[offset]=0"
        );
        assert_eq!(
            models_url("acme inc", "large model", 200),
            "/api/v1/models?provider=acme%20inc&query=large%20model&page[limit]=100&page[offset]=200"
        );
    }

    #[test]
    fn project_header_is_required_without_a_default() {
        assert_eq!(required_project(Some("project-a")).unwrap(), "project-a");
        assert_eq!(required_project(None).unwrap_err().status, 400);
        assert_eq!(required_project(Some(" ")).unwrap_err().status, 400);
    }

    fn integration(provider: &str) -> Integration {
        Integration {
            provider: provider.to_owned(),
            enabled: true,
            configured: true,
            status: "connected".to_owned(),
            missing_credentials: vec![],
            connection: None,
            metadata: BTreeMap::new(),
        }
    }

    #[test]
    fn error_states_and_upstream_detail_are_distinct() {
        assert_eq!(ClientError::new(401, "No").state(), "Not signed in");
        assert_eq!(ClientError::new(403, "No").state(), "Forbidden");
        assert_eq!(ClientError::new(404, "No").state(), "Route not mounted");
        assert_eq!(ClientError::new(500, "bad").state(), "Request failed");
        assert_eq!(
            ClientError::new(404, "No").at(SERVER_SETTINGS_ROUTE).route,
            Some(SERVER_SETTINGS_ROUTE)
        );
        let body: ErrorResponse =
            serde_json::from_str(r#"{"errors":[{"detail":"Invalid filter"}]}"#).unwrap();
        assert_eq!(body.errors[0].detail.as_deref(), Some("Invalid filter"));
    }

    #[test]
    fn integration_details_follow_upstream_precedence() {
        let mut github = integration("github");
        github.missing_credentials = vec!["GITHUB_TOKEN".into()];
        github.metadata.insert("strategy".into(), "app".into());
        github.metadata.insert("app_id".into(), "42".into());
        github.metadata.insert("slug".into(), "factory".into());
        assert_eq!(github.detail().as_deref(), Some("app: factory"));
        github.metadata.clear();
        assert_eq!(github.detail().as_deref(), Some("missing: GITHUB_TOKEN"));

        let mut slack = integration("slack");
        slack
            .metadata
            .insert("default_channel".into(), "runs".into());
        slack.connection = Some(IntegrationConnection {
            kind: "socket_mode".into(),
            last_error: None,
        });
        assert_eq!(slack.detail().as_deref(), Some("channel: runs"));
        slack.metadata.clear();
        assert_eq!(slack.detail().as_deref(), Some("socket mode"));
        slack.connection.as_mut().unwrap().last_error = Some("disconnected".into());
        assert_eq!(slack.detail().as_deref(), Some("disconnected"));
        slack.status = "disabled".into();
        assert_eq!(slack.status_label(), None);
    }

    #[test]
    fn model_identity_and_probe_mismatch_are_enforced() {
        let model = Model {
            id: "alpha".into(),
            provider: "local".into(),
            display_name: "Alpha".into(),
            limits: ModelLimits {
                context_window: 128_000,
            },
            estimated_output_tps: Some(85.9),
            aliases: vec!["a".into()],
            default: true,
            small_default: false,
            configured: true,
        };
        assert_eq!(model.key(), "local\0alpha");
        let mismatch = ProbeReport {
            route: Some("local/other".into()),
            outcome: ProbeOutcome::Passed,
        };
        assert_eq!(
            model_test_result(&model, Ok(mismatch)),
            ModelTestState::Failed("Server tested unexpected offering local/other".into())
        );
        let passed = ProbeReport {
            route: Some("local/alpha".into()),
            outcome: ProbeOutcome::Passed,
        };
        assert_eq!(model_test_result(&model, Ok(passed)), ModelTestState::Ok);
        let failed = ProbeReport {
            route: None,
            outcome: ProbeOutcome::Failed {
                error: ProbeError {
                    message: "denied".into(),
                },
            },
        };
        assert_eq!(
            model_test_result(&model, Ok(failed)),
            ModelTestState::Failed("denied".into())
        );
    }

    #[test]
    fn model_filters_hide_unconfigured_and_match_aliases() {
        let mut visible = Model {
            id: "alpha".into(),
            provider: "one".into(),
            display_name: "Alpha".into(),
            limits: ModelLimits {
                context_window: 1000,
            },
            estimated_output_tps: None,
            aliases: vec!["oracle".into()],
            default: false,
            small_default: false,
            configured: true,
        };
        let hidden = Model {
            configured: false,
            ..visible.clone()
        };
        assert_eq!(
            filter_models(&[visible.clone(), hidden], "", "oracle").len(),
            1
        );
        assert!(filter_models(&[visible.clone()], "", "zzz-no-match").is_empty());
        assert!(filter_models(&[visible.clone()], "two", "").is_empty());
        visible.configured = false;
        assert!(configured_models(&[visible]).is_empty());
    }
}
