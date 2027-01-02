use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const AGENTS: &str = "/api/stored/agents";
pub const SKILLS: &str = "/api/stored/skills";
pub const BUILDER_SETTINGS: &str = "/api/editor/builder/settings";
pub const BUILDER_INFRASTRUCTURE: &str = "/api/editor/builder/infrastructure";
pub const BUILDER_REGISTRIES: &str = "/api/editor/builder/registries";
pub const GITHUB_API: &str = "https://api.github.com";
pub const GITHUB_RAW: &str = "https://raw.githubusercontent.com";
pub const CREATE_INSTALL_RUN: &str = "/api/agent-builder/merge-template/create-run";
pub const STREAM_INSTALL: &str = "/api/agent-builder/merge-template/stream";
pub const OBSERVE_INSTALL: &str = "/api/agent-builder/merge-template/observe";
pub const INSTALL_RUNS: &str = "/api/agent-builder/merge-template/runs";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentFilters {
    pub status: Option<String>,
    pub author_id: Option<String>,
    pub visibility: Option<String>,
    pub favorited_only: bool,
    pub order_updated_desc: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkillFilters {
    pub status: Option<String>,
    pub author_id: Option<String>,
    pub visibility: Option<String>,
    pub favorited_only: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Author {
    pub id: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredAgent {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub visibility: Option<String>,
    pub status: Option<String>,
    pub author_id: Option<String>,
    pub author: Option<Author>,
    pub is_favorited: bool,
    pub favorite_count: Option<u64>,
    pub metadata: Option<Value>,
    pub model: Option<Value>,
}

impl StoredAgent {
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("Untitled agent")
    }

    pub fn author_label(&self) -> Option<&str> {
        self.author
            .as_ref()
            .and_then(|author| {
                author
                    .name
                    .as_deref()
                    .or(author.email.as_deref())
                    .or(author.id.as_deref())
            })
            .or(self.author_id.as_deref())
    }

    pub fn avatar_url(&self) -> Option<&str> {
        self.metadata.as_ref()?.get("avatarUrl")?.as_str()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub visibility: Option<String>,
    pub author_id: Option<String>,
    pub is_favorited: bool,
    pub favorite_count: Option<u64>,
    pub files: Vec<SkillFile>,
    pub metadata: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<SkillFile>>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentInput {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub tools: BTreeMap<String, Value>,
    pub agents: BTreeMap<String, Value>,
    pub workflows: BTreeMap<String, Value>,
    pub skills: BTreeMap<String, Value>,
    pub visibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_context_schema: Option<Value>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Value>,
    pub auto_publish: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CreateSkillInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub visibility: String,
    pub files: Vec<SkillFile>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSkillInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<SkillFile>>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct FavoriteState {
    pub favorited: bool,
    pub favorite_count: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct BuilderSettings {
    #[serde(rename = "templateSource")]
    pub template_source: Option<TemplateSource>,
    pub enabled: bool,
    pub features: Option<Value>,
    pub configuration: Option<Value>,
    pub model_policy: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSource {
    pub owner: String,
    pub catalogue_url: String,
}

impl BuilderSettings {
    pub fn feature(&self, name: &str) -> bool {
        self.features
            .as_ref()
            .and_then(|features| features.get("agent"))
            .and_then(|features| features.get(name))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Infrastructure {
    pub channels: Channels,
    pub browser: BrowserInfrastructure,
    pub registries: Value,
    pub workspace: WorkspaceInfrastructure,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Channels {
    pub providers: Vec<ChannelProvider>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ChannelProvider {
    pub id: Option<String>,
    pub name: Option<String>,
    pub provider: Option<String>,
    pub configured: bool,
    pub config: Vec<ConfigEntry>,
}

impl ChannelProvider {
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .or(self.provider.as_deref())
            .or(self.id.as_deref())
            .unwrap_or("Channel")
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowserInfrastructure {
    pub r#type: Option<String>,
    pub provider: Option<String>,
    pub env: Option<String>,
    pub registered: bool,
    pub available_providers: Vec<String>,
    pub config: Vec<ConfigEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkspaceInfrastructure {
    pub r#type: Option<String>,
    pub workspace_id: Option<String>,
    pub name: Option<String>,
    pub source: Option<String>,
    pub registered: bool,
    pub has_filesystem: bool,
    pub has_sandbox: bool,
    pub filesystem_provider: Option<String>,
    pub sandbox_provider: Option<String>,
    pub config: Vec<ConfigEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigEntry {
    pub key: String,
    pub value: Option<String>,
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Registry {
    pub id: String,
    pub enabled: bool,
    pub label: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RegistrySearch {
    pub skills: Vec<RegistrySkill>,
    pub count: usize,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub query: Option<String>,
    pub search_type: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RegistrySkill {
    pub id: String,
    pub name: String,
    pub installs: Option<u64>,
    pub top_source: Option<Value>,
    pub owner: String,
    pub repo: String,
    pub path: String,
}

impl RegistrySkill {
    pub fn source(&self) -> (&str, &str, &str) {
        if !self.owner.is_empty() {
            return (&self.owner, &self.repo, &self.path);
        }
        let source = self.top_source.as_ref();
        (
            source
                .and_then(|value| value.get("owner"))
                .and_then(Value::as_str)
                .unwrap_or_default(),
            source
                .and_then(|value| value.get("repo"))
                .and_then(Value::as_str)
                .unwrap_or_default(),
            source
                .and_then(|value| value.get("path").or_else(|| value.get("skillPath")))
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RegistryInstallInput {
    pub owner: String,
    pub repo: String,
    pub skill_name: String,
    pub visibility: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RegistryInstall {
    pub stored_skill_id: String,
    pub name: String,
    pub files_written: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Template {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub long_description: String,
    pub github_url: String,
    pub tags: Vec<String>,
    #[serde(rename = "imageURL", alias = "imageUrl")]
    pub image_url: Option<String>,
    pub agents: Vec<String>,
    pub tools: Vec<String>,
    pub workflows: Vec<String>,
    pub mcp: Vec<String>,
    pub networks: Vec<String>,
    pub use_case: String,
    pub supported_providers: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct InstallRun {
    pub run_id: String,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StreamInstallInput {
    pub input_data: TemplateInstallInput,
    pub request_context: SelectedModelContext,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SelectedModelContext {
    pub selected_model: SelectedModel,
}

impl SelectedModelContext {
    pub fn new(selected_model: SelectedModel) -> Self {
        Self { selected_model }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TemplateInstallInput {
    pub repo: String,
    #[serde(rename = "ref")]
    pub ref_: String,
    pub slug: String,
    pub variables: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TemplateInstallState {
    pub run_id: Option<String>,
    pub status: Option<String>,
    pub phase: Option<String>,
    pub error: Option<String>,
    pub current_step: Option<String>,
    pub completed_steps: Vec<String>,
    pub failed_steps: Vec<String>,
}

impl TemplateInstallState {
    pub fn apply(&mut self, record: &Value) {
        let kind = record
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let payload = record.get("payload").unwrap_or(&Value::Null);
        if let Some(run_id) = record
            .get("runId")
            .and_then(Value::as_str)
            .or_else(|| payload.get("runId").and_then(Value::as_str))
        {
            self.run_id = Some(run_id.to_owned());
        }
        match kind {
            "start" | "workflow-start" => {
                self.status = Some("running".into());
                self.phase = Some("initializing".into());
            }
            "step-start" | "workflow-step-start" => {
                self.phase = Some("processing".into());
                self.current_step = payload.get("id").and_then(Value::as_str).map(str::to_owned);
            }
            "step-result" | "workflow-step-result" => {
                if let Some(id) = payload.get("id").and_then(Value::as_str) {
                    match payload.get("status").and_then(Value::as_str) {
                        Some("success") => {
                            if !self.completed_steps.iter().any(|step| step == id) {
                                self.completed_steps.push(id.into());
                            }
                        }
                        Some("failed") => {
                            if !self.failed_steps.iter().any(|step| step == id) {
                                self.failed_steps.push(id.into());
                            }
                            self.status = Some("failed".into());
                            self.phase = Some("error".into());
                            self.error = Some(error_text(payload.get("error")));
                        }
                        _ => {}
                    }
                }
            }
            "step-finish" | "workflow-step-finish" => self.current_step = None,
            "finish" | "workflow-finish" => {
                if self.phase.as_deref() != Some("error") {
                    let status = payload
                        .get("workflowStatus")
                        .or_else(|| payload.get("status"))
                        .and_then(Value::as_str)
                        .unwrap_or("completed");
                    self.status = Some(status.into());
                    self.phase = Some(
                        if matches!(status, "failed" | "canceled" | "cancelled") {
                            "error"
                        } else {
                            "completed"
                        }
                        .into(),
                    );
                    if matches!(status, "failed" | "canceled" | "cancelled") {
                        self.error = payload
                            .get("error")
                            .or_else(|| {
                                payload
                                    .get("metadata")
                                    .and_then(|metadata| metadata.get("error"))
                            })
                            .map(|value| error_text(Some(value)));
                    }
                }
                self.current_step = None;
            }
            "error" => {
                self.status = Some("failed".into());
                self.phase = Some("error".into());
                self.error = Some(error_text(payload.get("error")));
            }
            _ => {}
        }
    }

    pub fn is_complete(&self) -> bool {
        self.phase.as_deref() == Some("completed")
    }
}

fn error_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(message)) => message.clone(),
        Some(Value::Null) | None => "Unknown error".into(),
        Some(value) => value.to_string(),
    }
}

pub fn parse_env_example(content: &str) -> BTreeMap<String, String> {
    content
        .lines()
        .filter_map(|line| {
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            if key.is_empty() {
                return None;
            }
            let masked = !value.is_empty() && value.chars().all(|character| character == '*');
            Some((
                key.to_owned(),
                if masked {
                    String::new()
                } else {
                    value.replace('"', "")
                },
            ))
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SelectedModel {
    pub provider: String,
    pub model_id: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeInput {
    pub resource_id: String,
    pub thread_id: String,
    pub with_run_status: bool,
    pub with_initial_history: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageInput {
    pub resource_id: String,
    pub thread_id: String,
    pub message: String,
    pub if_idle: Value,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SendMessageResponse {
    pub accepted: bool,
    pub run_id: Option<String>,
    pub error: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AbortThreadInput {
    pub resource_id: String,
    pub thread_id: String,
    pub clear_pending_signals: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AbortThreadResponse {
    pub aborted: bool,
    pub reason: Option<String>,
}

pub fn truncate_name(message: &str) -> String {
    const MAX: usize = 20;
    if message.chars().count() <= MAX {
        return message.to_owned();
    }
    message.chars().take(MAX).collect::<String>() + "…"
}

pub fn matches_search(name: &str, description: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || name.to_lowercase().contains(&query)
        || description.to_lowercase().contains(&query)
}

pub fn root_redirect(has_agents: bool) -> &'static str {
    if has_agents {
        "/agent-builder/agents"
    } else {
        "/agent-builder/agents/create"
    }
}

pub fn skill_row_path(skill: &StoredSkill, current_user: Option<&str>, library: bool) -> String {
    let owned = skill
        .author_id
        .as_deref()
        .is_none_or(|author| Some(author) == current_user);
    let mode = if !library && owned { "edit" } else { "view" };
    format!(
        "/agent-builder/skills/{}/{mode}",
        super::api::encode(&skill.id)
    )
}

pub fn next_copy_name(source: &str, existing: &[String]) -> String {
    let base = format!("{}-copy", source.trim().to_lowercase().replace(' ', "-"));
    if !existing.iter().any(|name| name == &base) {
        return base;
    }
    (2..)
        .map(|index| format!("{base}-{index}"))
        .find(|name| !existing.iter().any(|existing| existing == name))
        .unwrap_or(base)
}

pub fn missing_variables(variables: &BTreeMap<String, String>) -> Vec<String> {
    variables
        .iter()
        .filter(|(_, value)| value.trim().is_empty())
        .map(|(key, _)| key.clone())
        .collect()
}

pub fn install_branch(slug: &str) -> String {
    format!("feat/install-template-{slug}")
}

pub fn install_url(slug: &str, run_id: &str, provider: &str) -> String {
    format!(
        "/templates/{}?runId={}&resume=true&provider={}",
        super::api::encode(slug),
        super::api::encode(run_id),
        super::api::encode(provider)
    )
}

pub fn network_install_error(run_id: Option<&str>) -> String {
    match run_id {
        Some(run_id) => format!(
            "Network error during template installation (likely hot reload). Please refresh the page to resume from where you left off using runId: {run_id}"
        ),
        None => "Network error during template installation (likely hot reload). Please try again."
            .into(),
    }
}

pub fn is_network_error(message: &str) -> bool {
    let message = message.to_lowercase();
    ["failed to fetch", "networkerror", "network error", "fetch"]
        .iter()
        .any(|part| message.contains(part))
}

pub fn reconnect_delay(attempt: u32) -> u64 {
    500_u64
        .saturating_mul(2_u64.saturating_pow(attempt.min(16)))
        .min(10_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_search_is_case_insensitive() {
        assert!(matches_search("Weather Agent", "Forecast", "WEATHER"));
        assert!(matches_search("Weather Agent", "Forecast", " forecast "));
        assert!(!matches_search("Weather Agent", "Forecast", "railway"));
    }

    #[test]
    fn root_redirect_distinguishes_empty_and_populated() {
        assert_eq!(root_redirect(false), "/agent-builder/agents/create");
        assert_eq!(root_redirect(true), "/agent-builder/agents");
    }

    #[test]
    fn copy_names_avoid_existing_names() {
        assert_eq!(next_copy_name("My Skill", &[]), "my-skill-copy");
        assert_eq!(
            next_copy_name("My Skill", &["my-skill-copy".into()]),
            "my-skill-copy-2"
        );
    }

    #[test]
    fn install_validation_and_resume_url_protect_variables() {
        let variables = BTreeMap::from([
            ("API_KEY".into(), " ".into()),
            ("REGION".into(), "eu".into()),
        ]);
        assert_eq!(missing_variables(&variables), vec!["API_KEY"]);
        let url = install_url("weather agent", "run/1", "openai");
        assert!(url.contains("runId=run%2F1"));
        assert!(!url.contains("API_KEY"));
        assert_eq!(install_branch("weather"), "feat/install-template-weather");
    }

    #[test]
    fn reconnect_backoff_is_bounded() {
        assert_eq!(reconnect_delay(0), 500);
        assert_eq!(reconnect_delay(1), 1000);
        assert_eq!(reconnect_delay(20), 10_000);
    }

    #[test]
    fn starter_names_match_upstream_truncation() {
        assert_eq!(truncate_name("short"), "short");
        assert_eq!(
            truncate_name("123456789012345678901"),
            "12345678901234567890…"
        );
    }

    #[test]
    fn install_body_uses_upstream_field_names() {
        let input = StreamInstallInput {
            input_data: TemplateInstallInput {
                repo: "weather".into(),
                ref_: "main".into(),
                slug: "weather-agent".into(),
                variables: BTreeMap::new(),
            },
            request_context: SelectedModelContext::new(SelectedModel {
                provider: "openai".into(),
                model_id: "gpt".into(),
            }),
        };
        let value = serde_json::to_value(input).unwrap();
        assert_eq!(value["inputData"]["ref"], "main");
        assert_eq!(
            value["requestContext"]["selectedModel"]["provider"],
            "openai"
        );
        assert!(value.get("runId").is_none());
        assert!(value["inputData"].get("ref_").is_none());
    }

    #[test]
    fn template_records_drive_visible_install_state() {
        let mut state = TemplateInstallState::default();
        for record in [
            serde_json::json!({"type":"workflow-start","payload":{},"runId":"r1"}),
            serde_json::json!({"type":"workflow-step-start","payload":{"id":"clone"}}),
            serde_json::json!({"type":"workflow-step-result","payload":{"id":"clone","status":"success"}}),
            serde_json::json!({"type":"workflow-finish","payload":{"status":"success"}}),
        ] {
            state.apply(&record);
        }
        assert_eq!(state.run_id.as_deref(), Some("r1"));
        assert_eq!(state.completed_steps, ["clone"]);
        assert!(state.is_complete());

        let mut failed = TemplateInstallState::default();
        failed
            .apply(&serde_json::json!({"type":"error","payload":{"error":{"message":"offline"}}}));
        assert_eq!(failed.phase.as_deref(), Some("error"));
        assert!(failed.error.unwrap().contains("offline"));
    }

    #[test]
    fn env_examples_keep_real_values_and_clear_masked_secrets() {
        let masked = parse_env_example("OPENAI_API_KEY=****");
        let values = parse_env_example("# comment\nMODEL=gpt\nEMPTY=\n");
        assert_eq!(masked.get("OPENAI_API_KEY").map(String::as_str), Some(""));
        assert_eq!(values.get("MODEL").map(String::as_str), Some("gpt"));
        assert_eq!(values.get("EMPTY").map(String::as_str), Some(""));
        assert!(!values.contains_key("# comment"));
    }
}
