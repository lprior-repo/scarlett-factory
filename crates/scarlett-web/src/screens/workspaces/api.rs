use gloo_net::http::{Method, Response};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::sandbox::{SandboxDetails, SandboxFileEntry, SandboxService, VncPreview};
use super::skills::{RegistrySkills, SkillInstallResult, SkillUpdates, WorkspaceSkills};
use super::{ClientError, Workspace, WorkspaceInfo, WorkspaceItem};

pub trait SandboxApi: Send + Sync {
    fn details<'a>(
        &'a self,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SandboxDetails>, ClientError>>;
    fn services<'a>(
        &'a self,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SandboxService>, ClientError>>;
    fn files<'a>(
        &'a self,
        run_id: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SandboxFileEntry>, ClientError>>;
    fn file<'a>(
        &'a self,
        run_id: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>, ClientError>>;
    fn preview<'a>(
        &'a self,
        run_id: &'a str,
        port: u16,
    ) -> BoxFuture<'a, Result<String, ClientError>>;
    fn vnc<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<VncPreview, ClientError>>;
    fn access_command<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<String, ClientError>>;
}

pub trait WorkspaceApi: Send + Sync {
    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<Workspace>, ClientError>>;
    fn info<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WorkspaceInfo, ClientError>>;
    fn directory<'a>(
        &'a self,
        id: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, Result<Vec<WorkspaceItem>, ClientError>>;
    fn read<'a>(
        &'a self,
        id: &'a str,
        path: &'a str,
        encoding: Option<&'a str>,
    ) -> BoxFuture<'a, Result<WorkspaceFile, ClientError>>;
    fn mkdir<'a>(&'a self, id: &'a str, path: &'a str) -> BoxFuture<'a, Result<(), ClientError>>;
    fn delete<'a>(&'a self, id: &'a str, path: &'a str) -> BoxFuture<'a, Result<(), ClientError>>;
    fn search<'a>(
        &'a self,
        id: &'a str,
        query: &'a str,
    ) -> BoxFuture<'a, Result<Vec<WorkspaceSearchResult>, ClientError>>;
    fn search_skills<'a>(
        &'a self,
        id: &'a str,
        query: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SkillSearchResult>, ClientError>>;
    fn skills<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WorkspaceSkills, ClientError>>;
    fn skills_sh_search<'a>(
        &'a self,
        id: &'a str,
        query: &'a str,
        limit: u32,
    ) -> BoxFuture<'a, Result<RegistrySkills, ClientError>>;
    fn skills_sh_popular<'a>(
        &'a self,
        id: &'a str,
        limit: u32,
        offset: u32,
    ) -> BoxFuture<'a, Result<RegistrySkills, ClientError>>;
    fn skills_sh_preview<'a>(
        &'a self,
        id: &'a str,
        owner: &'a str,
        repo: &'a str,
        skill_name: &'a str,
    ) -> BoxFuture<'a, Result<String, ClientError>>;
    fn skills_sh_install<'a>(
        &'a self,
        id: &'a str,
        owner: &'a str,
        repo: &'a str,
        skill_name: &'a str,
    ) -> BoxFuture<'a, Result<SkillInstallResult, ClientError>>;
    fn skills_sh_update<'a>(
        &'a self,
        id: &'a str,
        skill_name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SkillUpdates, ClientError>>;
    fn skills_sh_remove<'a>(
        &'a self,
        id: &'a str,
        skill_name: &'a str,
    ) -> BoxFuture<'a, Result<SkillInstallResult, ClientError>>;
}

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WorkspaceFile {
    pub path: String,
    pub content: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub size: Option<u64>,
    #[serde(rename = "mimeType")]
    pub mime_type: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HttpSandboxApi {
    project_id: String,
}

#[derive(Clone, Debug)]
pub struct HttpWorkspaceApi {
    project_id: String,
}

pub const PROJECT_HEADER: &str = "X-Scarlett-Project";

pub fn project_subprotocols(project_id: &str) -> Result<[String; 2], ClientError> {
    let project_id = required_project(Some(project_id))?;
    Ok([
        String::from("scarlett.v1"),
        format!("scarlett.project.{project_id}"),
    ])
}

pub fn validate_reply_protocol(protocol: &str) -> Result<(), ClientError> {
    if protocol == "scarlett.v1" {
        Ok(())
    } else {
        Err(ClientError::transport(
            "Terminal protocol negotiation failed.".to_owned(),
        ))
    }
}

pub fn required_project(project_id: Option<&str>) -> Result<&str, ClientError> {
    project_id
        .filter(|project_id| !project_id.trim().is_empty())
        .ok_or_else(|| {
            ClientError::http(
                400,
                Some("Choose a project before making this request.".to_owned()),
            )
        })
}

fn project_request(
    method: Method,
    url: &str,
    project_id: &str,
) -> Result<gloo_net::http::RequestBuilder, ClientError> {
    let project_id = required_project(Some(project_id))?;
    Ok(gloo_net::http::RequestBuilder::new(url)
        .method(method)
        .header("accept", "application/json")
        .header(PROJECT_HEADER, project_id))
}

fn project_get(url: &str, project_id: &str) -> Result<gloo_net::http::RequestBuilder, ClientError> {
    project_request(Method::GET, url, project_id)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct WorkspaceSearchResult {
    pub id: String,
    pub score: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillSearchResult {
    pub skill_name: String,
    pub source: String,
    pub score: f64,
    pub skill_path: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceSearchKind {
    File,
    Skill,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSearchHit {
    pub kind: WorkspaceSearchKind,
    pub path: String,
    pub label: String,
    pub score: f64,
}

pub fn file_path_from_id(id: &str) -> String {
    match id.rfind("#chunk-") {
        Some(index)
            if id[index + 7..].bytes().all(|byte| byte.is_ascii_digit())
                && index + 7 < id.len() =>
        {
            id[..index].to_owned()
        }
        _ => id.to_owned(),
    }
}

pub fn basename(path: &str) -> String {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .next_back()
        .unwrap_or(path)
        .to_owned()
}

pub fn skill_file_path(result: &SkillSearchResult) -> String {
    result
        .skill_path
        .as_ref()
        .map(|path| format!("{}/SKILL.md", path.trim_end_matches('/')))
        .unwrap_or_else(|| result.source.clone())
}

pub fn merge_search_hits(
    files: Vec<WorkspaceSearchResult>,
    skills: Vec<SkillSearchResult>,
) -> Vec<WorkspaceSearchHit> {
    let mut hits = std::collections::BTreeMap::<String, WorkspaceSearchHit>::new();
    let mut add = |hit: WorkspaceSearchHit| {
        if hits
            .get(&hit.path)
            .is_none_or(|existing| existing.score < hit.score)
        {
            hits.insert(hit.path.clone(), hit);
        }
    };
    for result in files {
        let path = file_path_from_id(&result.id);
        add(WorkspaceSearchHit {
            kind: WorkspaceSearchKind::File,
            label: basename(&path),
            path,
            score: result.score,
        });
    }
    for result in skills {
        add(WorkspaceSearchHit {
            kind: WorkspaceSearchKind::Skill,
            path: skill_file_path(&result),
            label: result.skill_name,
            score: result.score,
        });
    }
    let mut hits = hits.into_values().collect::<Vec<_>>();
    hits.sort_by(|left, right| right.score.total_cmp(&left.score));
    hits
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
    detail: Option<String>,
    errors: Option<Vec<FailureEntry>>,
}

#[derive(Deserialize)]
struct FailureEntry {
    detail: Option<String>,
    message: Option<String>,
}

impl Failure {
    fn description(self) -> Option<String> {
        self.message
            .or(self.error)
            .or(self.detail)
            .or_else(|| {
                self.errors.and_then(|entries| {
                    entries.into_iter().find_map(|entry| {
                        entry.detail.or(entry.message)
                    })
                })
            })
    }
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Deserialize)]
struct Entries {
    entries: Vec<WorkspaceItem>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct SearchResults<T> {
    results: Vec<T>,
}

#[derive(Deserialize)]
struct PreviewContent {
    content: String,
}

#[derive(Serialize)]
struct PreviewRequest {
    port: u16,
    expires_in_secs: u32,
    signed: bool,
}

#[derive(Deserialize)]
struct UrlResponse {
    url: String,
}

#[derive(Serialize)]
struct AccessRequest {
    ttl_minutes: u32,
}

#[derive(Deserialize)]
struct CommandResponse {
    command: String,
}

#[derive(Serialize)]
struct MkdirRequest<'a> {
    path: &'a str,
    recursive: bool,
}

pub fn encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

pub fn run_url(run_id: &str, suffix: &str) -> String {
    format!("/api/v1/runs/{}{suffix}", encode(run_id))
}

pub fn workspace_url(id: &str, suffix: &str) -> String {
    format!("/api/workspaces/{}{suffix}", encode(id))
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ClientError> {
    let status = response.status();
    if response.ok() {
        return response
            .json()
            .await
            .map_err(|error| ClientError::transport(error.to_string()));
    }
    let body = response.json::<Failure>().await.ok();
    Err(ClientError::http(
        status,
        body.and_then(Failure::description),
    ))
}

pub fn terminal_preflight_url(run_id: &str) -> String {
    run_url(run_id, "/terminal?preflight")
}

pub async fn preflight_terminal(run_id: &str, project_id: &str) -> Result<(), ClientError> {
    let response = project_get(&terminal_preflight_url(run_id), project_id)?
        .send()
        .await
        .map_err(|error| ClientError::transport(error.to_string()))?;
    let status = response.status();
    if response.ok() {
        return Ok(());
    }
    let body = response.json::<Failure>().await.ok();
    Err(ClientError::http(
        status,
        body.and_then(Failure::description),
    ))
}

async fn request<T: DeserializeOwned>(
    method: Method,
    url: &str,
    project_id: &str,
    body: Option<&Value>,
) -> Result<T, ClientError> {
    let builder = project_request(method, url, project_id)?;
    let response = match body {
        Some(body) => builder
            .json(body)
            .map_err(|error| ClientError::transport(error.to_string()))?,
        None => builder
            .try_into()
            .map_err(|error: gloo_net::Error| ClientError::transport(error.to_string()))?,
    };
    let response = response
        .send()
        .await
        .map_err(|error| ClientError::transport(error.to_string()))?;
    decode(response).await
}

async fn get<T: DeserializeOwned>(url: &str, project_id: &str) -> Result<T, ClientError> {
    request(Method::GET, url, project_id, None).await
}

async fn post<T: DeserializeOwned>(
    url: &str,
    project_id: &str,
    body: &Value,
) -> Result<T, ClientError> {
    request(Method::POST, url, project_id, Some(body)).await
}

pub(super) async fn decision_search<T: DeserializeOwned>(
    project: &str,
    workspace: &str,
    data: Value,
) -> Result<T, ClientError> {
    let url = format!("/api/tools/search_content/execute?workspaceId={}", encode(workspace));
    post(&url, project, &serde_json::json!({"data":data})).await
}

impl HttpSandboxApi {
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
        }
    }

    pub fn with_project(project_id: impl Into<String>) -> Self {
        Self::new(project_id)
    }

    async fn details(&self, run_id: &str) -> Result<Option<SandboxDetails>, ClientError> {
        let response = project_get(&run_url(run_id, "/sandbox"), &self.project_id)?
            .send()
            .await
            .map_err(|error| ClientError::transport(error.to_string()))?;
        if response.status() == 404 {
            return Ok(None);
        }
        decode(response).await.map(Some)
    }

    async fn services(&self, run_id: &str) -> Result<Vec<SandboxService>, ClientError> {
        get::<Data<Vec<SandboxService>>>(&run_url(run_id, "/sandbox/services"), &self.project_id)
            .await
            .map(|data| data.data)
    }

    async fn files(&self, run_id: &str, path: &str) -> Result<Vec<SandboxFileEntry>, ClientError> {
        get::<Data<Vec<SandboxFileEntry>>>(
            &format!(
                "{}?path={}",
                run_url(run_id, "/sandbox/files"),
                encode(path)
            ),
            &self.project_id,
        )
        .await
        .map(|data| data.data)
    }

    async fn file(&self, run_id: &str, path: &str) -> Result<Vec<u8>, ClientError> {
        let response = project_get(
            &format!("{}?path={}", run_url(run_id, "/sandbox/file"), encode(path)),
            &self.project_id,
        )?
        .send()
        .await
        .map_err(|error| ClientError::transport(error.to_string()))?;
        if !response.ok() {
            return Err(ClientError::http(response.status(), None));
        }
        response
            .binary()
            .await
            .map_err(|error| ClientError::transport(error.to_string()))
    }

    async fn preview(&self, run_id: &str, port: u16) -> Result<String, ClientError> {
        let body = serde_json::to_value(PreviewRequest {
            port,
            expires_in_secs: 3600,
            signed: true,
        })
        .map_err(|error| ClientError::transport(error.to_string()))?;
        post::<UrlResponse>(&run_url(run_id, "/preview"), &self.project_id, &body)
            .await
            .map(|response| response.url)
    }

    async fn vnc(&self, run_id: &str) -> Result<VncPreview, ClientError> {
        post::<VncPreview>(
            &run_url(run_id, "/sandbox/vnc"),
            &self.project_id,
            &Value::Null,
        )
        .await
    }

    async fn access_command(&self, run_id: &str) -> Result<String, ClientError> {
        let body = serde_json::to_value(AccessRequest { ttl_minutes: 60 })
            .map_err(|error| ClientError::transport(error.to_string()))?;
        post::<CommandResponse>(&run_url(run_id, "/ssh"), &self.project_id, &body)
            .await
            .map(|response| response.command)
    }
}

impl HttpWorkspaceApi {
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
        }
    }

    pub fn with_project(project_id: impl Into<String>) -> Self {
        Self::new(project_id)
    }

    async fn list(&self) -> Result<Vec<Workspace>, ClientError> {
        #[derive(Deserialize)]
        struct List {
            workspaces: Vec<Workspace>,
        }
        get::<List>("/api/workspaces", &self.project_id)
            .await
            .map(|list| list.workspaces)
    }

    async fn info(&self, id: &str) -> Result<WorkspaceInfo, ClientError> {
        get(&workspace_url(id, ""), &self.project_id).await
    }

    async fn directory(&self, id: &str, path: &str) -> Result<Vec<WorkspaceItem>, ClientError> {
        let path = if path.is_empty() { "/" } else { path };
        get::<Entries>(
            &workspace_url(
                id,
                &format!("/fs/list?path={}&recursive=false", encode(path)),
            ),
            &self.project_id,
        )
        .await
        .and_then(|list| match list.error {
            Some(message) => Err(ClientError::http(404, Some(message))),
            None => Ok(list.entries),
        })
    }

    async fn read(
        &self,
        id: &str,
        path: &str,
        encoding: Option<&str>,
    ) -> Result<WorkspaceFile, ClientError> {
        let encoding = encoding
            .map(|value| format!("&encoding={}", encode(value)))
            .unwrap_or_default();
        get(
            &workspace_url(id, &format!("/fs/read?path={}{encoding}", encode(path))),
            &self.project_id,
        )
        .await
    }

    async fn mkdir(&self, id: &str, path: &str) -> Result<(), ClientError> {
        let body = serde_json::to_value(MkdirRequest {
            path,
            recursive: true,
        })
        .map_err(|error| ClientError::transport(error.to_string()))?;
        post::<Value>(&workspace_url(id, "/fs/mkdir"), &self.project_id, &body)
            .await
            .map(|_| ())
    }

    async fn delete(&self, id: &str, path: &str) -> Result<(), ClientError> {
        request::<Value>(
            Method::DELETE,
            &workspace_url(
                id,
                &format!("/fs/delete?path={}&recursive=true&force=true", encode(path)),
            ),
            &self.project_id,
            None,
        )
        .await
        .map(|_| ())
    }

    async fn search(
        &self,
        id: &str,
        query: &str,
    ) -> Result<Vec<WorkspaceSearchResult>, ClientError> {
        get::<SearchResults<WorkspaceSearchResult>>(
            &workspace_url(id, &format!("/search?query={}", encode(query))),
            &self.project_id,
        )
        .await
        .map(|response| response.results)
    }

    async fn search_skills(
        &self,
        id: &str,
        query: &str,
    ) -> Result<Vec<SkillSearchResult>, ClientError> {
        get::<SearchResults<SkillSearchResult>>(
            &workspace_url(id, &format!("/skills/search?query={}", encode(query))),
            &self.project_id,
        )
        .await
        .map(|response| response.results)
    }

    async fn skills(&self, id: &str) -> Result<WorkspaceSkills, ClientError> {
        get(&workspace_url(id, "/skills"), &self.project_id).await
    }

    async fn skills_sh_search(
        &self,
        id: &str,
        query: &str,
        limit: u32,
    ) -> Result<RegistrySkills, ClientError> {
        get(
            &workspace_url(
                id,
                &format!("/skills-sh/search?q={}&limit={limit}", encode(query)),
            ),
            &self.project_id,
        )
        .await
    }

    async fn skills_sh_popular(
        &self,
        id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<RegistrySkills, ClientError> {
        get(
            &workspace_url(
                id,
                &format!("/skills-sh/popular?limit={limit}&offset={offset}"),
            ),
            &self.project_id,
        )
        .await
    }

    async fn skills_sh_preview(
        &self,
        id: &str,
        owner: &str,
        repo: &str,
        skill_name: &str,
    ) -> Result<String, ClientError> {
        get::<PreviewContent>(
            &workspace_url(
                id,
                &format!(
                    "/skills-sh/preview?owner={}&repo={}&path={}",
                    encode(owner),
                    encode(repo),
                    encode(skill_name)
                ),
            ),
            &self.project_id,
        )
        .await
        .map(|response| response.content)
    }

    async fn skills_sh_install(
        &self,
        id: &str,
        owner: &str,
        repo: &str,
        skill_name: &str,
    ) -> Result<SkillInstallResult, ClientError> {
        let body = serde_json::json!({
            "owner": owner,
            "repo": repo,
            "skillName": skill_name,
        });
        post(
            &workspace_url(id, "/skills-sh/install"),
            &self.project_id,
            &body,
        )
        .await
    }

    async fn skills_sh_update(
        &self,
        id: &str,
        skill_name: Option<&str>,
    ) -> Result<SkillUpdates, ClientError> {
        let body = match skill_name {
            Some(skill_name) => serde_json::json!({"skillName": skill_name}),
            None => serde_json::json!({}),
        };
        post(
            &workspace_url(id, "/skills-sh/update"),
            &self.project_id,
            &body,
        )
        .await
    }

    async fn skills_sh_remove(
        &self,
        id: &str,
        skill_name: &str,
    ) -> Result<SkillInstallResult, ClientError> {
        let body = serde_json::json!({"skillName": skill_name});
        post(
            &workspace_url(id, "/skills-sh/remove"),
            &self.project_id,
            &body,
        )
        .await
    }
}

macro_rules! sandbox_delegate {
    ($name:ident ($($arg:ident : $ty:ty),*) -> $output:ty) => {
        fn $name<'a>(&'a self, $($arg: $ty),*) -> BoxFuture<'a, $output> {
            Box::pin(HttpSandboxApi::$name(self, $($arg),*))
        }
    };
}

impl SandboxApi for HttpSandboxApi {
    sandbox_delegate!(details(run_id: &'a str) -> Result<Option<SandboxDetails>, ClientError>);
    sandbox_delegate!(services(run_id: &'a str) -> Result<Vec<SandboxService>, ClientError>);
    sandbox_delegate!(files(run_id: &'a str, path: &'a str) -> Result<Vec<SandboxFileEntry>, ClientError>);
    sandbox_delegate!(file(run_id: &'a str, path: &'a str) -> Result<Vec<u8>, ClientError>);
    sandbox_delegate!(preview(run_id: &'a str, port: u16) -> Result<String, ClientError>);
    sandbox_delegate!(vnc(run_id: &'a str) -> Result<VncPreview, ClientError>);
    sandbox_delegate!(access_command(run_id: &'a str) -> Result<String, ClientError>);
}

macro_rules! workspace_delegate {
    ($name:ident ($($arg:ident : $ty:ty),*) -> $output:ty) => {
        fn $name<'a>(&'a self, $($arg: $ty),*) -> BoxFuture<'a, $output> {
            Box::pin(HttpWorkspaceApi::$name(self, $($arg),*))
        }
    };
}

impl WorkspaceApi for HttpWorkspaceApi {
    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<Workspace>, ClientError>> {
        Box::pin(HttpWorkspaceApi::list(self))
    }
    workspace_delegate!(info(id: &'a str) -> Result<WorkspaceInfo, ClientError>);
    workspace_delegate!(directory(id: &'a str, path: &'a str) -> Result<Vec<WorkspaceItem>, ClientError>);
    workspace_delegate!(read(id: &'a str, path: &'a str, encoding: Option<&'a str>) -> Result<WorkspaceFile, ClientError>);
    workspace_delegate!(mkdir(id: &'a str, path: &'a str) -> Result<(), ClientError>);
    workspace_delegate!(delete(id: &'a str, path: &'a str) -> Result<(), ClientError>);
    workspace_delegate!(search(id: &'a str, query: &'a str) -> Result<Vec<WorkspaceSearchResult>, ClientError>);
    workspace_delegate!(search_skills(id: &'a str, query: &'a str) -> Result<Vec<SkillSearchResult>, ClientError>);
    workspace_delegate!(skills(id: &'a str) -> Result<WorkspaceSkills, ClientError>);
    workspace_delegate!(skills_sh_search(id: &'a str, query: &'a str, limit: u32) -> Result<RegistrySkills, ClientError>);
    workspace_delegate!(skills_sh_popular(id: &'a str, limit: u32, offset: u32) -> Result<RegistrySkills, ClientError>);
    workspace_delegate!(skills_sh_preview(id: &'a str, owner: &'a str, repo: &'a str, path: &'a str) -> Result<String, ClientError>);
    workspace_delegate!(skills_sh_install(id: &'a str, owner: &'a str, repo: &'a str, skill_name: &'a str) -> Result<SkillInstallResult, ClientError>);
    workspace_delegate!(skills_sh_update(id: &'a str, skill_name: Option<&'a str>) -> Result<SkillUpdates, ClientError>);
    workspace_delegate!(skills_sh_remove(id: &'a str, skill_name: &'a str) -> Result<SkillInstallResult, ClientError>);
}
