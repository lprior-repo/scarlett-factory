use std::{collections::BTreeMap, fmt, future::Future, pin::Pin, sync::Arc};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use super::model::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientError {
    pub status: Option<u16>,
    pub message: String,
}

impl ClientError {
    pub fn new(status: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestSpec {
    pub method: &'static str,
    pub url: String,
    pub body: Option<Value>,
    pub project_id: Option<String>,
}

impl RequestSpec {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET",
            url: url.into(),
            body: None,
            project_id: None,
        }
    }

    pub fn json(method: &'static str, url: impl Into<String>, body: Value) -> Self {
        Self {
            method,
            url: url.into(),
            body: Some(body),
            project_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    Data(Value),
    Comment(String),
}

pub type TransportFuture<T> = Pin<Box<dyn Future<Output = Result<T, ClientError>>>>;

pub trait Transport: Send + Sync {
    fn execute(&self, request: RequestSpec) -> TransportFuture<Value>;
    fn stream(&self, request: RequestSpec) -> TransportFuture<Vec<StreamEvent>>;

    fn stream_records(&self, request: RequestSpec) -> TransportFuture<Vec<StreamEvent>> {
        self.stream(request)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HttpTransport;

impl Transport for HttpTransport {
    fn execute(&self, request: RequestSpec) -> TransportFuture<Value> {
        Box::pin(execute_http(request))
    }

    fn stream(&self, request: RequestSpec) -> TransportFuture<Vec<StreamEvent>> {
        Box::pin(stream_http(request))
    }

    fn stream_records(&self, request: RequestSpec) -> TransportFuture<Vec<StreamEvent>> {
        Box::pin(stream_records_http(request))
    }
}

#[derive(Clone)]
pub struct BuilderClient {
    transport: Arc<dyn Transport>,
    project_id: String,
}

impl PartialEq for BuilderClient {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.transport, &other.transport)
    }
}

impl BuilderClient {
    pub fn new(transport: Arc<dyn Transport>, project_id: impl Into<String>) -> Self {
        Self {
            transport,
            project_id: project_id.into(),
        }
    }

    pub async fn execute(&self, request: RequestSpec) -> Result<Value, ClientError> {
        self.transport.execute(self.scoped(request)?).await
    }

    pub async fn stream(&self, request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
        self.transport.stream(self.scoped(request)?).await
    }

    pub async fn stream_records(
        &self,
        request: RequestSpec,
    ) -> Result<Vec<StreamEvent>, ClientError> {
        self.transport.stream_records(self.scoped(request)?).await
    }

    fn scoped(&self, mut request: RequestSpec) -> Result<RequestSpec, ClientError> {
        if !request.url.starts_with("/api/") {
            return Ok(request);
        }
        let project_id = self.project_id.trim();
        if project_id.is_empty() {
            return Err(ClientError::new(
                Some(400),
                "X-Scarlett-Project is required for project-scoped requests.",
            ));
        }
        request.project_id = Some(project_id.to_owned());
        Ok(request)
    }

    pub async fn get<T: DeserializeOwned>(&self, url: String) -> Result<T, ClientError> {
        decode(self.execute(RequestSpec::get(url)).await?)
    }

    pub async fn send<T: DeserializeOwned>(&self, request: RequestSpec) -> Result<T, ClientError> {
        decode(self.execute(request).await?)
    }

    pub async fn list_agents(
        &self,
        filters: AgentFilters,
    ) -> Result<Vec<StoredAgent>, ClientError> {
        let response: AgentList = self.get(agents_url(filters)).await?;
        Ok(response.agents)
    }

    pub async fn get_agent(&self, id: &str) -> Result<Option<StoredAgent>, ClientError> {
        match self.get(format!("{AGENTS}/{}", encode(id))).await {
            Ok(agent) => Ok(Some(agent)),
            Err(error) if error.status == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn create_agent(&self, input: CreateAgentInput) -> Result<StoredAgent, ClientError> {
        self.send(RequestSpec::json(
            "POST",
            AGENTS,
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn update_agent(
        &self,
        id: &str,
        input: UpdateAgentInput,
    ) -> Result<StoredAgent, ClientError> {
        self.send(RequestSpec::json(
            "PATCH",
            format!("{AGENTS}/{}", encode(id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn delete_agent(&self, id: &str) -> Result<(), ClientError> {
        self.execute(RequestSpec {
            method: "DELETE",
            url: format!("{AGENTS}/{}", encode(id)),
            body: None,
            project_id: None,
        })
        .await
        .map(|_| ())
    }

    pub async fn set_agent_favorite(
        &self,
        id: &str,
        favorited: bool,
    ) -> Result<FavoriteState, ClientError> {
        let method = if favorited { "PUT" } else { "DELETE" };
        self.send(RequestSpec {
            method,
            url: format!("{AGENTS}/{}/favorite", encode(id)),
            body: None,
            project_id: None,
        })
        .await
    }

    pub async fn list_skills(
        &self,
        filters: SkillFilters,
    ) -> Result<Vec<StoredSkill>, ClientError> {
        let response: SkillList = self.get(skills_url(filters)).await?;
        Ok(response.skills)
    }

    pub async fn get_skill(&self, id: &str) -> Result<Option<StoredSkill>, ClientError> {
        match self.get(format!("{SKILLS}/{}", encode(id))).await {
            Ok(skill) => Ok(Some(skill)),
            Err(error) if error.status == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn create_skill(&self, input: CreateSkillInput) -> Result<StoredSkill, ClientError> {
        self.send(RequestSpec::json(
            "POST",
            SKILLS,
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn update_skill(
        &self,
        id: &str,
        input: UpdateSkillInput,
    ) -> Result<StoredSkill, ClientError> {
        self.send(RequestSpec::json(
            "PATCH",
            format!("{SKILLS}/{}", encode(id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn delete_skill(&self, id: &str) -> Result<(), ClientError> {
        self.execute(RequestSpec {
            method: "DELETE",
            url: format!("{SKILLS}/{}", encode(id)),
            body: None,
            project_id: None,
        })
        .await
        .map(|_| ())
    }

    pub async fn set_skill_favorite(
        &self,
        id: &str,
        favorited: bool,
    ) -> Result<FavoriteState, ClientError> {
        let method = if favorited { "PUT" } else { "DELETE" };
        self.send(RequestSpec {
            method,
            url: format!("{SKILLS}/{}/favorite", encode(id)),
            body: None,
            project_id: None,
        })
        .await
    }

    pub async fn builder_settings(&self) -> Result<BuilderSettings, ClientError> {
        self.get(BUILDER_SETTINGS.into()).await
    }

    pub async fn infrastructure(&self) -> Result<Infrastructure, ClientError> {
        self.get(BUILDER_INFRASTRUCTURE.into()).await
    }

    pub async fn registries(&self) -> Result<Vec<Registry>, ClientError> {
        let response: RegistryList = self.get(BUILDER_REGISTRIES.into()).await?;
        Ok(response.registries)
    }

    pub async fn search_registry(
        &self,
        id: &str,
        query: &str,
    ) -> Result<RegistrySearch, ClientError> {
        self.get(format!(
            "{BUILDER_REGISTRIES}/{}/search?q={}&limit=10",
            encode(id),
            encode(query)
        ))
        .await
    }

    pub async fn popular_registry(&self, id: &str) -> Result<RegistrySearch, ClientError> {
        self.get(format!(
            "{BUILDER_REGISTRIES}/{}/popular?limit=10&offset=0",
            encode(id)
        ))
        .await
    }

    pub async fn preview_registry(
        &self,
        id: &str,
        skill: &RegistrySkill,
    ) -> Result<String, ClientError> {
        let response: RegistryPreview = self
            .get(format!(
                "{BUILDER_REGISTRIES}/{}/preview?owner={}&repo={}&path={}",
                encode(id),
                encode(&skill.owner),
                encode(&skill.repo),
                encode(&skill.path)
            ))
            .await?;
        Ok(response.content)
    }

    pub async fn install_registry_skill(
        &self,
        id: &str,
        input: RegistryInstallInput,
    ) -> Result<RegistryInstall, ClientError> {
        self.send(RequestSpec::json(
            "POST",
            format!("{BUILDER_REGISTRIES}/{}/install", encode(id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn subscribe(
        &self,
        agent_id: &str,
        input: SubscribeInput,
    ) -> Result<Vec<StreamEvent>, ClientError> {
        self.stream(RequestSpec::json(
            "POST",
            format!("/api/agents/{}/threads/subscribe", encode(agent_id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn send_message(
        &self,
        agent_id: &str,
        input: SendMessageInput,
    ) -> Result<SendMessageResponse, ClientError> {
        self.send(RequestSpec::json(
            "POST",
            format!("/api/agents/{}/send-message", encode(agent_id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn abort_thread(
        &self,
        agent_id: &str,
        input: AbortThreadInput,
    ) -> Result<AbortThreadResponse, ClientError> {
        self.send(RequestSpec::json(
            "POST",
            format!("/api/agents/{}/threads/abort", encode(agent_id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn templates(&self) -> Result<Vec<Template>, ClientError> {
        let response: Vec<Template> = self.get(TEMPLATE_CATALOGUE.into()).await?;
        Ok(with_weather_template(response))
    }

    pub async fn template_environment(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
    ) -> Result<BTreeMap<String, String>, ClientError> {
        let url = format!(
            "{GITHUB_RAW}/{}/{}/{}/.env.example",
            encode(owner),
            encode(repo),
            encode(branch)
        );
        match self.execute(RequestSpec::get(url)).await {
            Ok(value) => {
                let content = value.as_str().ok_or_else(|| {
                    ClientError::new(None, "The environment response was not text.")
                })?;
                Ok(parse_env_example(content))
            }
            Err(error) if error.status == Some(404) => Ok(BTreeMap::new()),
            Err(error) => Err(error),
        }
    }

    pub async fn repository_template(
        &self,
        owner: &str,
        repo: &str,
    ) -> Result<Template, ClientError> {
        let value = self
            .execute(RequestSpec::get(format!(
                "{GITHUB_API}/repos/{}/{}",
                encode(owner),
                encode(repo)
            )))
            .await?;
        template_from_repository(&value, repo)
    }

    pub async fn create_install_run(&self) -> Result<InstallRun, ClientError> {
        self.send(RequestSpec {
            method: "POST",
            url: CREATE_INSTALL_RUN.into(),
            body: None,
            project_id: None,
        })
        .await
    }

    pub async fn install_run(&self, id: &str) -> Result<InstallRun, ClientError> {
        self.get(format!("{INSTALL_RUNS}/{}", encode(id))).await
    }

    pub async fn stream_install(
        &self,
        id: &str,
        input: StreamInstallInput,
    ) -> Result<Vec<StreamEvent>, ClientError> {
        self.stream_records(RequestSpec::json(
            "POST",
            format!("{STREAM_INSTALL}?runId={}", encode(id)),
            serde_json::to_value(input).map_err(json_error)?,
        ))
        .await
    }

    pub async fn observe_install(&self, id: &str) -> Result<Vec<StreamEvent>, ClientError> {
        self.stream_records(RequestSpec {
            method: "POST",
            url: format!("{OBSERVE_INSTALL}?runId={}", encode(id)),
            body: None,
            project_id: None,
        })
        .await
    }
}

fn with_weather_template(response: Vec<Template>) -> Vec<Template> {
    let mut templates = Vec::with_capacity(response.len() + 1);
    templates.push(weather_template());
    templates.extend(response);
    templates
}

fn template_from_repository(value: &Value, repo: &str) -> Result<Template, ClientError> {
    if value.get("is_template").and_then(Value::as_bool) != Some(true) {
        return Err(ClientError::new(
            None,
            "Repo is not a template, please update the repo settings to make it a template",
        ));
    }
    let name = value.get("name").and_then(Value::as_str).unwrap_or(repo);
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Ok(Template {
        title: name.into(),
        slug: name.into(),
        description: description.into(),
        long_description: description.into(),
        github_url: value
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
        ..Default::default()
    })
}

fn weather_template() -> Template {
    Template {
        title: "Weather Agent".into(),
        slug: "weather-agent".into(),
        github_url: "https://github.com/mastra-ai/weather-agent".into(),
        description: "Get weather information of any city.".into(),
        long_description:
            "One Agent, one Workflow and one Tool to bring you the weather in your city.".into(),
        tags: vec!["Agent".into(), "Workflow".into(), "Tool".into()],
        supported_providers: vec![
            "openai".into(),
            "anthropic".into(),
            "google".into(),
            "groq".into(),
        ],
        agents: vec!["weatherAgent".into()],
        tools: vec!["weatherTool".into()],
        workflows: vec!["weatherWorkflow".into()],
        ..Default::default()
    }
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ClientError> {
    serde_json::from_value(value).map_err(|error| {
        ClientError::new(
            None,
            format!("The server returned an invalid response: {error}"),
        )
    })
}

fn json_error(error: serde_json::Error) -> ClientError {
    ClientError::new(None, error.to_string())
}

pub fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
        .to_string()
        .replace("%2E", ".")
        .replace("%2D", "-")
        .replace("%5F", "_")
        .replace("%7E", "~")
}

pub fn agents_url(filters: AgentFilters) -> String {
    let mut query = vec!["page=0".to_owned(), "perPage=100".to_owned()];
    if let Some(status) = filters.status {
        query.push(format!("status={status}"));
    }
    if let Some(author) = filters.author_id {
        query.push(format!("authorId={}", encode(&author)));
    }
    if let Some(visibility) = filters.visibility {
        query.push(format!("visibility={visibility}"));
    }
    if filters.favorited_only {
        query.push("favoritedOnly=true".into());
    }
    if filters.order_updated_desc {
        query.push("orderBy%5Bfield%5D=updatedAt".into());
        query.push("orderBy%5Bdirection%5D=DESC".into());
    }
    format!("{AGENTS}?{}", query.join("&"))
}

pub fn skills_url(filters: SkillFilters) -> String {
    let mut query = vec!["page=0".to_owned(), "perPage=100".to_owned()];
    if let Some(status) = filters.status {
        query.push(format!("status={status}"));
    }
    if let Some(author) = filters.author_id {
        query.push(format!("authorId={}", encode(&author)));
    }
    if let Some(visibility) = filters.visibility {
        query.push(format!("visibility={visibility}"));
    }
    if filters.favorited_only {
        query.push("favoritedOnly=true".into());
    }
    format!("{SKILLS}?{}", query.join("&"))
}

#[cfg(target_arch = "wasm32")]
fn browser_request(
    request: &RequestSpec,
    method: gloo_net::http::Method,
    accept: &str,
) -> gloo_net::http::RequestBuilder {
    let builder = gloo_net::http::RequestBuilder::new(&request.url)
        .method(method)
        .header("accept", accept);
    match &request.project_id {
        Some(project_id) => builder.header("X-Scarlett-Project", project_id),
        None => builder,
    }
}

#[cfg(target_arch = "wasm32")]
async fn browser_send(
    builder: gloo_net::http::RequestBuilder,
    body: Option<Value>,
) -> Result<gloo_net::http::Response, ClientError> {
    let response = match body {
        Some(body) => {
            builder
                .json(&body)
                .map_err(|error| ClientError::new(None, error.to_string()))?
                .send()
                .await
        }
        None => builder.send().await,
    };
    response.map_err(|error| ClientError::new(None, error.to_string()))
}

#[cfg(target_arch = "wasm32")]
async fn stream_records_http(request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
    use gloo_net::http::Method;
    use js_sys::{Reflect, Uint8Array};
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{ReadableStreamDefaultReader, TextDecodeOptions, TextDecoder};

    let method = Method::from_bytes(request.method.as_bytes())
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let builder = browser_request(&request, method, "application/x-ndjson");
    let response = browser_send(builder, request.body).await?;
    let status = response.status();
    if !(200..300).contains(&status) {
        let value: Value = response.json().await.unwrap_or(Value::Null);
        return Err(ClientError::new(
            Some(status),
            error_message(&value, status),
        ));
    }
    let body = response
        .body()
        .ok_or_else(|| ClientError::new(None, "The server returned no stream body."))?;
    let reader = ReadableStreamDefaultReader::new(&body)
        .map_err(|_| ClientError::new(None, "Could not read the server stream."))?;
    let decoder = TextDecoder::new()
        .map_err(|_| ClientError::new(None, "Could not decode the server stream."))?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    let done_key = JsValue::from_str("done");
    let value_key = JsValue::from_str("value");
    let mut pending = String::new();
    let mut events = Vec::new();
    loop {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| ClientError::new(None, "The server stream ended unexpectedly."))?;
        let done = Reflect::get(&result, &done_key)
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        if done {
            pending.push_str(
                &decoder.decode().map_err(|_| {
                    ClientError::new(None, "Could not decode the final stream chunk.")
                })?,
            );
            events.extend(super::common::drain_records(&mut pending, true)?);
            return Ok(events);
        }
        let value = Reflect::get(&result, &value_key)
            .map_err(|_| ClientError::new(None, "The server returned an invalid stream chunk."))?;
        let bytes = Uint8Array::new(&value);
        let mut chunk = vec![0; bytes.length() as usize];
        bytes.copy_to(&mut chunk);
        pending.push_str(
            &decoder
                .decode_with_u8_array_and_options(&chunk, &options)
                .map_err(|_| ClientError::new(None, "Could not decode a stream chunk."))?,
        );
        events.extend(super::common::drain_records(&mut pending, false)?);
        if events.len() > super::common::MAX_STREAM_EVENTS
            || pending.len() > super::common::MAX_EVENT_BYTES
        {
            return Err(ClientError::new(
                None,
                "The server sent too much stream data.",
            ));
        }
    }
}

#[cfg(target_arch = "wasm32")]
async fn stream_http(request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
    use gloo_net::http::Method;
    use js_sys::{Reflect, Uint8Array};
    use wasm_bindgen::JsValue;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{ReadableStreamDefaultReader, TextDecodeOptions, TextDecoder};

    let method = Method::from_bytes(request.method.as_bytes())
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let builder = browser_request(&request, method, "text/event-stream");
    let response = browser_send(builder, request.body).await?;
    let status = response.status();
    if !(200..300).contains(&status) {
        let value: Value = response.json().await.unwrap_or(Value::Null);
        return Err(ClientError::new(
            Some(status),
            error_message(&value, status),
        ));
    }
    let body = response
        .body()
        .ok_or_else(|| ClientError::new(None, "The server returned no stream body."))?;
    let reader = ReadableStreamDefaultReader::new(&body)
        .map_err(|_| ClientError::new(None, "Could not read the server stream."))?;
    let decoder = TextDecoder::new()
        .map_err(|_| ClientError::new(None, "Could not decode the server stream."))?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    let done_key = JsValue::from_str("done");
    let value_key = JsValue::from_str("value");
    let mut pending = String::new();
    let mut events = Vec::new();
    loop {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| ClientError::new(None, "The server stream ended unexpectedly."))?;
        let done = Reflect::get(&result, &done_key)
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        if done {
            pending.push_str(
                &decoder.decode().map_err(|_| {
                    ClientError::new(None, "Could not decode the final stream chunk.")
                })?,
            );
            if !pending.trim().is_empty() {
                events.extend(super::common::decode_sse_frame(&pending));
            }
            return Ok(events);
        }
        let value = Reflect::get(&result, &value_key)
            .map_err(|_| ClientError::new(None, "The server returned an invalid stream chunk."))?;
        let bytes = Uint8Array::new(&value);
        let mut chunk = vec![0; bytes.length() as usize];
        bytes.copy_to(&mut chunk);
        pending.push_str(
            &decoder
                .decode_with_u8_array_and_options(&chunk, &options)
                .map_err(|_| ClientError::new(None, "Could not decode a stream chunk."))?,
        );
        events.extend(super::common::drain_sse(&mut pending)?);
        if events.len() > super::common::MAX_STREAM_EVENTS {
            return Err(ClientError::new(
                None,
                "The server sent too many stream events.",
            ));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn stream_http(request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
    let _ = request;
    Err(ClientError::new(
        None,
        "Streaming requires the browser target.",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
async fn stream_records_http(request: RequestSpec) -> Result<Vec<StreamEvent>, ClientError> {
    let _ = request;
    Err(ClientError::new(
        None,
        "Streaming requires the browser target.",
    ))
}

#[cfg(target_arch = "wasm32")]
async fn execute_http(request: RequestSpec) -> Result<Value, ClientError> {
    use gloo_net::http::Method;
    let method = Method::from_bytes(request.method.as_bytes())
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let builder = browser_request(&request, method, "application/json");
    let response = browser_send(builder, request.body).await?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    if (200..300).contains(&status) {
        return Ok(value);
    }
    Err(ClientError::new(
        Some(status),
        error_message(&value, status),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
async fn execute_http(request: RequestSpec) -> Result<Value, ClientError> {
    let _ = request;
    Err(ClientError::new(None, "HTTP requires the browser target."))
}

fn error_message(value: &Value, status: u16) -> String {
    ["message", "error", "reason"]
        .into_iter()
        .find_map(|key| value.get(key)?.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Request failed with HTTP {status}."))
}

#[derive(Deserialize)]
struct AgentList {
    agents: Vec<StoredAgent>,
}
#[derive(Deserialize)]
struct SkillList {
    skills: Vec<StoredSkill>,
}
#[derive(Deserialize)]
struct RegistryList {
    registries: Vec<Registry>,
}
#[derive(Deserialize)]
struct RegistryPreview {
    content: String,
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::task::{Context, Poll, Wake, Waker};

    use super::*;

    fn block_on<F: Future>(future: F) -> F::Output {
        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(Noop));
        let mut context = Context::from_waker(&waker);
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    struct RecordingTransport {
        response: Value,
        requests: Mutex<Vec<RequestSpec>>,
    }

    impl RecordingTransport {
        fn new(response: Value) -> Self {
            Self {
                response,
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl Transport for RecordingTransport {
        fn execute(&self, request: RequestSpec) -> TransportFuture<Value> {
            self.requests.lock().unwrap().push(request);
            let response = self.response.clone();
            Box::pin(async move { Ok(response) })
        }

        fn stream(&self, request: RequestSpec) -> TransportFuture<Vec<StreamEvent>> {
            self.requests.lock().unwrap().push(request);
            Box::pin(async move { Ok(Vec::new()) })
        }
    }

    struct FailingTransport {
        error: ClientError,
    }

    impl Transport for FailingTransport {
        fn execute(&self, _request: RequestSpec) -> TransportFuture<Value> {
            let error = self.error.clone();
            Box::pin(async move { Err(error) })
        }

        fn stream(&self, _request: RequestSpec) -> TransportFuture<Vec<StreamEvent>> {
            let error = self.error.clone();
            Box::pin(async move { Err(error) })
        }
    }

    #[test]
    fn agent_filters_encode_upstream_query_names() {
        let url = agents_url(AgentFilters {
            status: Some("draft".into()),
            author_id: Some("user / one".into()),
            visibility: Some("public".into()),
            favorited_only: true,
            order_updated_desc: true,
        });
        assert!(url.contains("status=draft"));
        assert!(url.contains("authorId=user%20%2F%20one"));
        assert!(url.contains("favoritedOnly=true"));
        assert!(url.contains("orderBy%5Bfield%5D=updatedAt"));
        assert!(url.contains("orderBy%5Bdirection%5D=DESC"));
    }

    #[test]
    fn path_encoding_preserves_url_unreserved_characters() {
        assert_eq!(encode("a b/c.d-e_f~"), "a%20b%2Fc.d-e_f~");
    }

    #[test]
    fn install_routes_put_run_id_in_query() {
        let input = StreamInstallInput {
            input_data: TemplateInstallInput {
                repo: "r".into(),
                ref_: "main".into(),
                slug: "s".into(),
                variables: Default::default(),
            },
            request_context: SelectedModelContext {
                selected_model: SelectedModel {
                    provider: "p".into(),
                    model_id: "m".into(),
                },
            },
        };
        let value = serde_json::to_value(input).unwrap();
        assert!(value.get("runId").is_none());
        assert!(CREATE_INSTALL_RUN.ends_with("/create-run"));
        assert!(OBSERVE_INSTALL.ends_with("/observe"));
    }

    #[test]
    fn project_scope_is_required_only_for_api_requests() {
        let client = BuilderClient::new(Arc::new(HttpTransport), "project-1");
        let scoped = client.scoped(RequestSpec::get(AGENTS)).unwrap();
        assert_eq!(scoped.project_id.as_deref(), Some("project-1"));
        let public = client.scoped(RequestSpec::get(TEMPLATE_CATALOGUE)).unwrap();
        assert_eq!(public.project_id, None);
        let missing = BuilderClient::new(Arc::new(HttpTransport), " ")
            .scoped(RequestSpec::get(AGENTS))
            .unwrap_err();
        assert_eq!(missing.status, Some(400));
    }

    #[test]
    fn catalogue_keeps_the_weather_template_first() {
        let remote = Template {
            slug: "remote".into(),
            title: "Remote".into(),
            ..Default::default()
        };
        let templates = with_weather_template(vec![remote]);
        assert_eq!(templates.len(), 2);
        assert_eq!(templates[0].slug, "weather-agent");
        assert_eq!(templates[1].slug, "remote");
        assert_eq!(with_weather_template(vec![]).len(), 1);
    }

    #[test]
    fn repository_template_requires_the_template_flag() {
        let rejected = template_from_repository(&serde_json::json!({"name": "plain"}), "plain");
        assert!(rejected.is_err());
        let template = template_from_repository(
            &serde_json::json!({
                "is_template": true,
                "name": "weather-agent",
                "description": null,
                "html_url": "https://github.com/mastra-ai/weather-agent"
            }),
            "fallback",
        )
        .unwrap();
        assert_eq!(template.slug, "weather-agent");
        assert_eq!(template.description, "");
        assert_eq!(
            template.github_url,
            "https://github.com/mastra-ai/weather-agent"
        );
        let unnamed =
            template_from_repository(&serde_json::json!({"is_template": true}), "fallback")
                .unwrap();
        assert_eq!(unnamed.slug, "fallback");
    }

    #[test]
    fn templates_come_from_the_live_catalogue_transport() {
        let transport = Arc::new(RecordingTransport::new(
            serde_json::json!([{"slug": "remote", "title": "Remote"}]),
        ));
        let client = BuilderClient::new(transport.clone(), "project-1");
        let templates = block_on(client.templates()).unwrap();
        assert_eq!(templates.len(), 2);
        assert_eq!(templates[1].slug, "remote");
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, TEMPLATE_CATALOGUE);
        assert_eq!(requests[0].project_id, None);
    }

    #[test]
    fn template_environment_reads_the_raw_repository_file() {
        let transport = Arc::new(RecordingTransport::new(serde_json::json!(
            "OPENAI_API_KEY=********
# comment\nMODEL=gpt-4o\n"
        )));
        let client = BuilderClient::new(transport.clone(), "project-1");
        let environment =
            block_on(client.template_environment("mastra-ai", "weather agent", "main")).unwrap();
        assert_eq!(
            environment.get("OPENAI_API_KEY").map(String::as_str),
            Some("")
        );
        assert_eq!(environment.get("MODEL").map(String::as_str), Some("gpt-4o"));
        assert_eq!(environment.len(), 2);
        let requests = transport.requests.lock().unwrap();
        assert_eq!(
            requests[0].url,
            "https://raw.githubusercontent.com/mastra-ai/weather%20agent/main/.env.example"
        );
        assert_eq!(requests[0].project_id, None);
    }

    #[test]
    fn template_environment_treats_a_missing_file_as_empty() {
        let transport = Arc::new(FailingTransport {
            error: ClientError::new(Some(404), "missing"),
        });
        let client = BuilderClient::new(transport, "project-1");
        let environment = block_on(client.template_environment("o", "r", "main")).unwrap();
        assert!(environment.is_empty());
        let failing = Arc::new(FailingTransport {
            error: ClientError::new(Some(503), "offline"),
        });
        let client = BuilderClient::new(failing, "project-1");
        let error = block_on(client.template_environment("o", "r", "main")).unwrap_err();
        assert_eq!(error.status, Some(503));
    }

    #[test]
    fn errors_keep_status_and_server_message() {
        let error = ClientError::new(Some(503), "offline");
        assert_eq!(error.status, Some(503));
        assert_eq!(error.to_string(), "offline");
        assert_eq!(
            error_message(&serde_json::json!({"error":"denied"}), 403),
            "denied"
        );
    }
}
