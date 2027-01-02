use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use gloo_net::http::{Method, Request, RequestBuilder, Response};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::common::ClientError;

pub const ENVIRONMENTS: &str = "/api/v1/environments";
pub const MCPS: &str = "/api/v1/mcp-servers";
pub const VARIABLES: &str = "/api/v1/variables";
pub const SECRETS: &str = "/api/v1/secrets";
pub const SERVER_SETTINGS: &str = "/api/v1/settings";
pub const PROJECT_HEADER: &str = "X-Scarlett-Project";

fn scoped_headers(project_id: &str) -> [(&'static str, &str); 2] {
    [("accept", "application/json"), (PROJECT_HEADER, project_id)]
}

pub fn encode(value: &str) -> String {
    const COMPONENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(value, COMPONENT).to_string()
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ImageSettings {
    pub docker: Option<String>,
    pub dockerfile: Option<DockerfileSource>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DockerfileSource {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ResourceSettings {
    pub cpu: Option<i32>,
    pub memory: Option<String>,
    pub disk: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct NetworkSettings {
    pub mode: String,
    pub allow: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LifecycleSettings {
    pub preserve: bool,
    pub stop_on_terminal: bool,
    pub auto_stop: Option<String>,
}

impl Default for LifecycleSettings {
    fn default() -> Self {
        Self {
            preserve: false,
            stop_on_terminal: true,
            auto_stop: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Environment {
    pub id: String,
    pub revision: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub image: ImageSettings,
    pub resources: ResourceSettings,
    pub network: NetworkSettings,
    pub lifecycle: LifecycleSettings,
    pub labels: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct EnvironmentSettings {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub image: ImageSettings,
    pub resources: ResourceSettings,
    pub network: NetworkSettings,
    pub lifecycle: LifecycleSettings,
    pub labels: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct CreateEnvironmentRequest {
    pub id: String,
    #[serde(flatten)]
    pub settings: EnvironmentSettings,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct McpServer {
    pub id: String,
    pub revision: String,
    pub display_name: String,
    pub description: Option<String>,
    pub transport: McpTransportView,
    pub startup_timeout_secs: u64,
    pub tool_timeout_secs: u64,
}

impl Default for McpServer {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: String::new(),
            display_name: String::new(),
            description: None,
            transport: McpTransportView::Stdio {
                command: Vec::new(),
                env_keys: Vec::new(),
            },
            startup_timeout_secs: 0,
            tool_timeout_secs: 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransportView {
    Stdio {
        command: Vec<String>,
        env_keys: Vec<String>,
    },
    Http {
        #[serde(default)]
        protocol: McpProtocol,
        url: String,
        header_keys: Vec<String>,
    },
    Sandbox {
        #[serde(default)]
        protocol: McpProtocol,
        command: Vec<String>,
        port: u16,
        env_keys: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum McpProtocol {
    #[default]
    StreamableHttp,
    Sse,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransportInput {
    Stdio {
        command: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol: Option<McpProtocol>,
        url: String,
        headers: BTreeMap<String, String>,
    },
    Sandbox {
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol: Option<McpProtocol>,
        command: Vec<String>,
        port: u16,
        env: BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct McpServerSettings {
    pub display_name: String,
    pub description: Option<String>,
    pub transport: McpTransportInput,
    pub startup_timeout_secs: u64,
    pub tool_timeout_secs: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CreateMcpServerRequest {
    pub id: String,
    #[serde(flatten)]
    pub settings: McpServerSettings,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CreateVariableRequest {
    pub name: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct UpdateVariableRequest {
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecretType {
    #[default]
    Token,
    Oauth,
    File,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SecretMetadata {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: SecretType,
    #[serde(default)]
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CreateSecretRequest {
    pub name: String,
    pub value: String,
    #[serde(rename = "type")]
    pub kind: SecretType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DeleteSecretRequest<'a> {
    pub name: &'a str,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ServerSettings {
    pub server: ServerNamespace,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ServerNamespace {
    pub sandbox: SandboxSettings,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SandboxSettings {
    pub providers: BTreeMap<String, ProviderSettings>,
    #[serde(default)]
    pub host_processes: Option<HostProcessesSettings>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ProviderSettings {
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct HostProcessesSettings {
    pub enabled: bool,
}

pub type ClientFuture<T> = Pin<Box<dyn Future<Output = Result<T, ClientError>> + 'static>>;

pub trait SettingsClient: 'static {
    fn server_settings(&self) -> ClientFuture<ServerSettings>;
    fn list_environments(&self) -> ClientFuture<Vec<Environment>>;
    fn environment(&self, id: String) -> ClientFuture<Environment>;
    fn create_environment(&self, input: CreateEnvironmentRequest) -> ClientFuture<Environment>;
    fn replace_environment(
        &self,
        id: String,
        revision: String,
        input: EnvironmentSettings,
    ) -> ClientFuture<Environment>;
    fn delete_environment(&self, id: String, revision: String) -> ClientFuture<()>;
    fn list_mcps(&self) -> ClientFuture<Vec<McpServer>>;
    fn mcp(&self, id: String) -> ClientFuture<McpServer>;
    fn create_mcp(&self, input: CreateMcpServerRequest) -> ClientFuture<McpServer>;
    fn replace_mcp(
        &self,
        id: String,
        revision: String,
        input: McpServerSettings,
    ) -> ClientFuture<McpServer>;
    fn delete_mcp(&self, id: String, revision: String) -> ClientFuture<()>;
    fn list_variables(&self) -> ClientFuture<Vec<Variable>>;
    fn variable(&self, name: String) -> ClientFuture<Variable>;
    fn create_variable(&self, input: CreateVariableRequest) -> ClientFuture<Variable>;
    fn replace_variable(
        &self,
        name: String,
        input: UpdateVariableRequest,
    ) -> ClientFuture<Variable>;
    fn delete_variable(&self, name: String) -> ClientFuture<()>;
    fn list_secrets(&self) -> ClientFuture<Vec<SecretMetadata>>;
    fn create_secret(&self, input: CreateSecretRequest) -> ClientFuture<SecretMetadata>;
    fn delete_secret(&self, name: String) -> ClientFuture<()>;
}

#[derive(Clone)]
pub struct HttpSettingsClient {
    pub project_id: String,
}

fn ready<T: 'static>(
    future: impl Future<Output = Result<T, ClientError>> + 'static,
) -> ClientFuture<T> {
    Box::pin(future)
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<dyn SettingsClient>,
    pub project_id: String,
}

impl Client {
    pub fn new(project_id: impl Into<String>, client: impl SettingsClient) -> Self {
        Self {
            inner: Arc::new(client),
            project_id: project_id.into(),
        }
    }

    pub fn http(project_id: impl Into<String>) -> Self {
        let project_id = project_id.into();
        Self::new(project_id.clone(), HttpSettingsClient::new(project_id))
    }
}

impl PartialEq for Client {
    fn eq(&self, other: &Self) -> bool {
        self.project_id == other.project_id && Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl SettingsClient for Client {
    fn server_settings(&self) -> ClientFuture<ServerSettings> {
        self.inner.server_settings()
    }
    fn list_environments(&self) -> ClientFuture<Vec<Environment>> {
        self.inner.list_environments()
    }
    fn environment(&self, id: String) -> ClientFuture<Environment> {
        self.inner.environment(id)
    }
    fn create_environment(&self, input: CreateEnvironmentRequest) -> ClientFuture<Environment> {
        self.inner.create_environment(input)
    }
    fn replace_environment(
        &self,
        id: String,
        revision: String,
        input: EnvironmentSettings,
    ) -> ClientFuture<Environment> {
        self.inner.replace_environment(id, revision, input)
    }
    fn delete_environment(&self, id: String, revision: String) -> ClientFuture<()> {
        self.inner.delete_environment(id, revision)
    }
    fn list_mcps(&self) -> ClientFuture<Vec<McpServer>> {
        self.inner.list_mcps()
    }
    fn mcp(&self, id: String) -> ClientFuture<McpServer> {
        self.inner.mcp(id)
    }
    fn create_mcp(&self, input: CreateMcpServerRequest) -> ClientFuture<McpServer> {
        self.inner.create_mcp(input)
    }
    fn replace_mcp(
        &self,
        id: String,
        revision: String,
        input: McpServerSettings,
    ) -> ClientFuture<McpServer> {
        self.inner.replace_mcp(id, revision, input)
    }
    fn delete_mcp(&self, id: String, revision: String) -> ClientFuture<()> {
        self.inner.delete_mcp(id, revision)
    }
    fn list_variables(&self) -> ClientFuture<Vec<Variable>> {
        self.inner.list_variables()
    }
    fn variable(&self, name: String) -> ClientFuture<Variable> {
        self.inner.variable(name)
    }
    fn create_variable(&self, input: CreateVariableRequest) -> ClientFuture<Variable> {
        self.inner.create_variable(input)
    }
    fn replace_variable(
        &self,
        name: String,
        input: UpdateVariableRequest,
    ) -> ClientFuture<Variable> {
        self.inner.replace_variable(name, input)
    }
    fn delete_variable(&self, name: String) -> ClientFuture<()> {
        self.inner.delete_variable(name)
    }
    fn list_secrets(&self) -> ClientFuture<Vec<SecretMetadata>> {
        self.inner.list_secrets()
    }
    fn create_secret(&self, input: CreateSecretRequest) -> ClientFuture<SecretMetadata> {
        self.inner.create_secret(input)
    }
    fn delete_secret(&self, name: String) -> ClientFuture<()> {
        self.inner.delete_secret(name)
    }
}

impl SettingsClient for HttpSettingsClient {
    fn server_settings(&self) -> ClientFuture<ServerSettings> {
        let client = self.clone();
        ready(async move {
            let request = client.build(client.request(Method::GET, SERVER_SETTINGS))?;
            client.send(request).await
        })
    }

    fn list_environments(&self) -> ClientFuture<Vec<Environment>> {
        let client = self.clone();
        ready(async move {
            let request = client.build(client.request(Method::GET, ENVIRONMENTS))?;
            client
                .send::<Data<Vec<Environment>>>(request)
                .await
                .map(|data| data.data)
        })
    }

    fn environment(&self, id: String) -> ClientFuture<Environment> {
        let client = self.clone();
        ready(async move {
            let request = client
                .build(client.request(Method::GET, &format!("{ENVIRONMENTS}/{}", encode(&id))))?;
            client.send(request).await
        })
    }

    fn create_environment(&self, input: CreateEnvironmentRequest) -> ClientFuture<Environment> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::POST, ENVIRONMENTS)
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn replace_environment(
        &self,
        id: String,
        revision: String,
        input: EnvironmentSettings,
    ) -> ClientFuture<Environment> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::PUT, &format!("{ENVIRONMENTS}/{}", encode(&id)))
                .header("If-Match", &revision)
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn delete_environment(&self, id: String, revision: String) -> ClientFuture<()> {
        let client = self.clone();
        ready(async move {
            let request = client.build(
                client
                    .request(Method::DELETE, &format!("{ENVIRONMENTS}/{}", encode(&id)))
                    .header("If-Match", &revision),
            )?;
            client.send_unit(request).await
        })
    }

    fn list_mcps(&self) -> ClientFuture<Vec<McpServer>> {
        let client = self.clone();
        ready(async move {
            let request = client.build(client.request(Method::GET, MCPS))?;
            client
                .send::<Data<Vec<McpServer>>>(request)
                .await
                .map(|data| data.data)
        })
    }

    fn mcp(&self, id: String) -> ClientFuture<McpServer> {
        let client = self.clone();
        ready(async move {
            let request =
                client.build(client.request(Method::GET, &format!("{MCPS}/{}", encode(&id))))?;
            client.send(request).await
        })
    }

    fn create_mcp(&self, input: CreateMcpServerRequest) -> ClientFuture<McpServer> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::POST, MCPS)
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn replace_mcp(
        &self,
        id: String,
        revision: String,
        input: McpServerSettings,
    ) -> ClientFuture<McpServer> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::PUT, &format!("{MCPS}/{}", encode(&id)))
                .header("If-Match", &revision)
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn delete_mcp(&self, id: String, revision: String) -> ClientFuture<()> {
        let client = self.clone();
        ready(async move {
            let request = client.build(
                client
                    .request(Method::DELETE, &format!("{MCPS}/{}", encode(&id)))
                    .header("If-Match", &revision),
            )?;
            client.send_unit(request).await
        })
    }

    fn list_variables(&self) -> ClientFuture<Vec<Variable>> {
        let client = self.clone();
        ready(async move {
            let request = client.build(client.request(Method::GET, VARIABLES))?;
            client
                .send::<Data<Vec<Variable>>>(request)
                .await
                .map(|data| data.data)
        })
    }

    fn variable(&self, name: String) -> ClientFuture<Variable> {
        let client = self.clone();
        ready(async move {
            let request = client
                .build(client.request(Method::GET, &format!("{VARIABLES}/{}", encode(&name))))?;
            client.send(request).await
        })
    }

    fn create_variable(&self, input: CreateVariableRequest) -> ClientFuture<Variable> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::POST, VARIABLES)
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn replace_variable(
        &self,
        name: String,
        input: UpdateVariableRequest,
    ) -> ClientFuture<Variable> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::PUT, &format!("{VARIABLES}/{}", encode(&name)))
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn delete_variable(&self, name: String) -> ClientFuture<()> {
        let client = self.clone();
        ready(async move {
            let request = client
                .build(client.request(Method::DELETE, &format!("{VARIABLES}/{}", encode(&name))))?;
            client.send_unit(request).await
        })
    }

    fn list_secrets(&self) -> ClientFuture<Vec<SecretMetadata>> {
        let client = self.clone();
        ready(async move {
            let request = client.build(client.request(Method::GET, SECRETS))?;
            client
                .send::<Data<Vec<SecretMetadata>>>(request)
                .await
                .map(|data| data.data)
        })
    }

    fn create_secret(&self, input: CreateSecretRequest) -> ClientFuture<SecretMetadata> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::POST, SECRETS)
                .json(&input)
                .map_err(transport)?;
            client.send(request).await
        })
    }

    fn delete_secret(&self, name: String) -> ClientFuture<()> {
        let client = self.clone();
        ready(async move {
            let request = client
                .request(Method::DELETE, SECRETS)
                .json(&DeleteSecretRequest { name: &name })
                .map_err(transport)?;
            client.send_unit(request).await
        })
    }
}

impl HttpSettingsClient {
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
        }
    }

    fn request(&self, method: Method, url: &str) -> RequestBuilder {
        let mut builder = RequestBuilder::new(url).method(method);
        for (name, value) in scoped_headers(&self.project_id) {
            builder = builder.header(name, value);
        }
        builder
    }

    fn build(&self, builder: RequestBuilder) -> Result<Request, ClientError> {
        builder.build().map_err(transport)
    }

    async fn send<T: DeserializeOwned>(&self, request: Request) -> Result<T, ClientError> {
        let response = request
            .send()
            .await
            .map_err(|error| transport(format!("Could not read Factory's response: {error}")))?;
        decode(response).await
    }

    async fn send_unit(&self, request: Request) -> Result<(), ClientError> {
        let response = request
            .send()
            .await
            .map_err(|error| transport(format!("Could not read Factory's response: {error}")))?;
        if response.ok() {
            Ok(())
        } else {
            Err(error_from_response(response).await)
        }
    }
}

fn transport(error: impl std::fmt::Display) -> ClientError {
    ClientError::transport(error.to_string())
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Deserialize)]
struct Failure {
    errors: Option<Vec<FailureDetail>>,
    message: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct FailureDetail {
    detail: Option<String>,
}

async fn error_from_response(response: Response) -> ClientError {
    let status = response.status();
    let body = response.json::<Failure>().await.ok();
    let message = body.and_then(|body| {
        body.errors
            .and_then(|errors| {
                errors
                    .into_iter()
                    .find_map(|error| error.detail.filter(|detail| !detail.is_empty()))
            })
            .or(body.message)
            .or(body.error)
    });
    ClientError::http(
        status,
        message.or_else(|| Some(response.status_text().to_owned())),
    )
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ClientError> {
    if response.ok() {
        return response.json().await.map_err(transport);
    }
    Err(error_from_response(response).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_percent_encodes_path_segments() {
        assert_eq!(encode("a/b c"), "a%2Fb%20c");
        assert_eq!(encode("DEFAULT_BRANCH"), "DEFAULT_BRANCH");
    }

    #[test]
    fn environment_list_uses_data_envelope() {
        let parsed: Data<Vec<Environment>> = serde_json::from_str(
            r#"{"data":[{"id":"dev","revision":"abc","provider":"docker","image":{"docker":"ubuntu:24.04","dockerfile":null},"resources":{"cpu":4,"memory":"8GB","disk":"16GB"},"network":{"mode":"allow_all","allow":[]},"lifecycle":{"preserve":false,"stop_on_terminal":true,"auto_stop":null},"labels":{},"env":{}}],"meta":{"total":1}}"#,
        )
        .unwrap();
        assert_eq!(parsed.data.len(), 1);
        assert_eq!(parsed.data[0].resources.cpu, Some(4));
    }

    #[test]
    fn mcp_view_never_deserializes_values() {
        let server: McpServer = serde_json::from_str(
            r#"{"id":"github","revision":"abc","display_name":"GitHub","description":null,"transport":{"type":"stdio","command":["npx","server"],"env_keys":["GITHUB_TOKEN"]},"startup_timeout_secs":10,"tool_timeout_secs":60}"#,
        )
        .unwrap();
        match server.transport {
            McpTransportView::Stdio { env_keys, .. } => assert_eq!(env_keys, vec!["GITHUB_TOKEN"]),
            other => panic!("unexpected transport {other:?}"),
        }
    }

    #[test]
    fn create_secret_serializes_type_and_omits_empty_description() {
        let body = serde_json::to_value(CreateSecretRequest {
            name: "TOKEN".into(),
            value: "value".into(),
            kind: SecretType::Token,
            description: None,
        })
        .unwrap();
        assert_eq!(
            body,
            serde_json::json!({"name":"TOKEN","value":"value","type":"token"})
        );
    }

    #[test]
    fn mcp_default_protocol_is_omitted_from_input() {
        let input = McpTransportInput::Http {
            protocol: None,
            url: "https://example.com/mcp".into(),
            headers: BTreeMap::new(),
        };
        let body = serde_json::to_value(input).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"type":"http","url":"https://example.com/mcp","headers":{}})
        );
    }

    #[test]
    fn update_variable_omits_empty_description() {
        let body = serde_json::to_value(UpdateVariableRequest {
            value: "1".into(),
            description: None,
        })
        .unwrap();
        assert_eq!(body, serde_json::json!({"value":"1"}));
    }

    #[test]
    fn client_is_scoped_by_project_header() {
        let client = HttpSettingsClient::new("project/a");
        assert_eq!(client.project_id, "project/a");
        assert_eq!(
            scoped_headers(&client.project_id),
            [
                ("accept", "application/json"),
                (PROJECT_HEADER, "project/a")
            ]
        );
        assert_eq!(ENVIRONMENTS, "/api/v1/environments");
    }

    #[test]
    fn successful_response_fields_are_required() {
        assert!(
            serde_json::from_str::<Environment>(
                r#"{"id":"dev","revision":"r","provider":"docker"}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<McpServer>(r#"{"id":"m","revision":"r","display_name":"M"}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<McpTransportView>(
                r#"{"type":"http","url":"https://example.com"}"#
            )
            .is_err()
        );
        let transport: McpTransportView =
            serde_json::from_str(r#"{"type":"http","url":"https://example.com","header_keys":[]}"#)
                .unwrap();
        assert!(matches!(
            transport,
            McpTransportView::Http {
                protocol: McpProtocol::StreamableHttp,
                ..
            }
        ));
        assert!(serde_json::from_str::<Variable>(r#"{"name":"A","value":"1"}"#).is_err());
        assert!(serde_json::from_str::<SecretMetadata>(r#"{"name":"A","type":"token"}"#).is_err());
        assert!(serde_json::from_str::<ServerSettings>("{}").is_err());
        assert!(serde_json::from_str::<ServerSettings>(r#"{"server":{}}"#).is_err());
    }

    #[test]
    fn signed_cpu_values_deserialize_without_wrapping() {
        let resources: ResourceSettings =
            serde_json::from_str(r#"{"cpu":-1,"memory":null,"disk":null}"#).unwrap();
        assert_eq!(resources.cpu, Some(-1));
    }

    #[test]
    fn unauthorized_response_body_is_preserved() {
        let failure: Failure = serde_json::from_str(r#"{"message":"unauthorized"}"#).unwrap();
        assert_eq!(failure.message.as_deref(), Some("unauthorized"));
        let error = ClientError::http(401, failure.message);
        assert_eq!(error.description("fallback"), "unauthorized");
    }
}
