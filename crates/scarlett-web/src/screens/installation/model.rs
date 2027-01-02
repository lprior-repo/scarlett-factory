use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const PROVIDERS: [Provider; 3] = [
    Provider {
        id: "anthropic",
        label: "Anthropic",
        env_var: "ANTHROPIC_API_KEY",
        help_url: "https://console.anthropic.com/settings/keys",
        help_text: "Create one in the Anthropic Console under Settings → API keys.",
    },
    Provider {
        id: "openai",
        label: "OpenAI",
        env_var: "OPENAI_API_KEY",
        help_url: "https://platform.openai.com/api-keys",
        help_text: "Create one in the OpenAI platform under API keys.",
    },
    Provider {
        id: "gemini",
        label: "Gemini",
        env_var: "GEMINI_API_KEY",
        help_url: "https://aistudio.google.com/apikey",
        help_text: "Create one in Google AI Studio.",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub env_var: &'static str,
    pub help_url: &'static str,
    pub help_text: &'static str,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Session {
    #[serde(default)]
    pub completed_steps: Vec<String>,
    #[serde(default)]
    pub llm: Option<LlmSummary>,
    #[serde(default)]
    pub server: Option<ServerConfig>,
    #[serde(default)]
    pub object_store: Option<ObjectStoreSummary>,
    #[serde(default)]
    pub sandbox: Option<SandboxSummary>,
    #[serde(default)]
    pub github: Option<GithubSummary>,
    #[serde(default)]
    pub prefill: Prefill,
}

impl Session {
    pub fn completed(&self, step: &str) -> bool {
        self.completed_steps
            .iter()
            .any(|candidate| candidate == step)
    }

    pub fn canonical_url(&self) -> &str {
        self.server
            .as_ref()
            .map(|server| server.canonical_url.as_str())
            .filter(|url| !url.is_empty())
            .unwrap_or(&self.prefill.canonical_url)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Prefill {
    #[serde(default)]
    pub canonical_url: String,
    #[serde(default)]
    pub object_store_local_root: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ServerConfig {
    pub canonical_url: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct LlmSummary {
    #[serde(default)]
    pub providers: Vec<LlmProvider>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct LlmProvider {
    pub provider: String,
    #[serde(default)]
    pub configured: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ObjectStoreProvider {
    Local,
    S3,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ObjectStoreSummary {
    pub provider: ObjectStoreProvider,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub credential_mode: Option<CredentialMode>,
    #[serde(default)]
    pub manual_credentials_saved: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CredentialMode {
    #[default]
    Runtime,
    AccessKey,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SandboxProvider {
    Docker,
    Daytona,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SandboxSummary {
    pub provider: SandboxProvider,
    #[serde(default)]
    pub api_key_saved: bool,
    #[serde(default = "default_allow_local")]
    pub allow_local: bool,
}

const fn default_allow_local() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum GithubStrategy {
    Token,
    App,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct GithubSummary {
    pub strategy: GithubStrategy,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub owner: Option<GithubOwner>,
    #[serde(default)]
    pub app_name: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub allowed_username: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GithubOwner {
    Personal,
    Org { slug: String },
}

impl Default for GithubOwner {
    fn default() -> Self {
        Self::Personal
    }
}

impl GithubOwner {
    pub fn description(&self) -> String {
        match self {
            Self::Personal => "Personal account".into(),
            Self::Org { slug } if slug.is_empty() => "Organization".into(),
            Self::Org { slug } => format!("@{slug} (organization)"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Finish {
    pub status: String,
    pub restart_url: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct GithubManifest {
    pub manifest: serde_json::Value,
    pub github_form_action: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectStoreForm {
    pub provider: ObjectStoreProvider,
    pub local_root: String,
    pub bucket: String,
    pub region: String,
    pub credential_mode: CredentialMode,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub manual_credentials_saved: bool,
}

impl Default for ObjectStoreForm {
    fn default() -> Self {
        Self {
            provider: ObjectStoreProvider::Local,
            local_root: String::new(),
            bucket: String::new(),
            region: String::new(),
            credential_mode: CredentialMode::Runtime,
            access_key_id: String::new(),
            secret_access_key: String::new(),
            manual_credentials_saved: false,
        }
    }
}

impl ObjectStoreForm {
    pub fn hydrate(current: &Self, session: &Session) -> Self {
        let mut form = Self {
            local_root: if current.local_root.is_empty() {
                session.prefill.object_store_local_root.clone()
            } else {
                current.local_root.clone()
            },
            ..current.clone()
        };
        let Some(summary) = &session.object_store else {
            return form;
        };
        if current == &Self::default() {
            form.provider = summary.provider.clone();
        }
        match &form.provider {
            ObjectStoreProvider::Local => {
                if current.local_root.is_empty() {
                    if let Some(root) = &summary.root {
                        form.local_root = root.clone();
                    }
                }
            }
            ObjectStoreProvider::S3 => {
                if current.bucket.is_empty() {
                    form.bucket = summary.bucket.clone().unwrap_or_default();
                }
                if current.region.is_empty() {
                    form.region = summary.region.clone().unwrap_or_default();
                }
                if current == &Self::default() {
                    form.credential_mode = summary.credential_mode.unwrap_or_default();
                }
                form.manual_credentials_saved = summary.manual_credentials_saved;
            }
        }
        form
    }

    pub fn validation_error(&self) -> Option<ValidationError> {
        match self.provider {
            ObjectStoreProvider::Local if self.local_root.trim().is_empty() => {
                Some(ValidationError::new(
                    "Enter the local object-store directory before continuing.",
                    "object_store_local_root",
                ))
            }
            ObjectStoreProvider::S3 if self.bucket.trim().is_empty() => Some(ValidationError::new(
                "Enter the S3 bucket before continuing.",
                "object_store_bucket",
            )),
            ObjectStoreProvider::S3 if self.region.trim().is_empty() => Some(ValidationError::new(
                "Enter the AWS region before continuing.",
                "object_store_region",
            )),
            ObjectStoreProvider::S3
                if self.credential_mode == CredentialMode::AccessKey
                    && !self.keep_saved_credentials()
                    && self.access_key_id.trim().is_empty() =>
            {
                Some(ValidationError::new(
                    "Enter the AWS access key ID before continuing.",
                    "aws_access_key_id",
                ))
            }
            ObjectStoreProvider::S3
                if self.credential_mode == CredentialMode::AccessKey
                    && !self.keep_saved_credentials()
                    && self.secret_access_key.trim().is_empty() =>
            {
                Some(ValidationError::new(
                    "Enter the AWS secret access key before continuing.",
                    "aws_secret_access_key",
                ))
            }
            _ => None,
        }
    }

    fn keep_saved_credentials(&self) -> bool {
        self.manual_credentials_saved
            && self.access_key_id.trim().is_empty()
            && self.secret_access_key.trim().is_empty()
    }

    pub fn payload(&self) -> ObjectStorePayload {
        match self.provider {
            ObjectStoreProvider::Local => ObjectStorePayload::Local {
                root: self.local_root.trim().into(),
            },
            ObjectStoreProvider::S3 => ObjectStorePayload::S3 {
                bucket: self.bucket.trim().into(),
                region: self.region.trim().into(),
                credential_mode: self.credential_mode,
                access_key_id: (self.credential_mode == CredentialMode::AccessKey)
                    .then(|| nonempty(self.access_key_id.trim()))
                    .flatten(),
                secret_access_key: (self.credential_mode == CredentialMode::AccessKey)
                    .then(|| nonempty(self.secret_access_key.trim()))
                    .flatten(),
            },
        }
    }
}

fn nonempty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.into())
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum ObjectStorePayload {
    Local {
        root: String,
    },
    S3 {
        bucket: String,
        region: String,
        credential_mode: CredentialMode,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_key_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        secret_access_key: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidationError {
    pub message: &'static str,
    pub field: &'static str,
}

impl ValidationError {
    pub const fn new(message: &'static str, field: &'static str) -> Self {
        Self { message, field }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SandboxForm {
    pub provider: SandboxProvider,
    pub api_key: String,
    pub api_key_saved: bool,
    pub allow_local: bool,
}

impl Default for SandboxForm {
    fn default() -> Self {
        Self {
            provider: SandboxProvider::Docker,
            api_key: String::new(),
            api_key_saved: false,
            allow_local: true,
        }
    }
}

impl SandboxForm {
    pub fn hydrate(current: &Self, session: &Session) -> Self {
        let Some(summary) = &session.sandbox else {
            return if current.api_key.is_empty() {
                Self::default()
            } else {
                Self {
                    api_key_saved: false,
                    ..current.clone()
                }
            };
        };
        if !current.api_key.is_empty() {
            return Self {
                api_key_saved: summary.api_key_saved,
                ..current.clone()
            };
        }
        Self {
            provider: summary.provider.clone(),
            api_key: String::new(),
            api_key_saved: summary.api_key_saved,
            allow_local: summary.allow_local,
        }
    }

    pub fn validation_error(&self) -> Option<ValidationError> {
        (self.provider == SandboxProvider::Daytona
            && self.api_key.trim().is_empty()
            && !self.api_key_saved)
            .then_some(ValidationError::new(
                "Enter the Daytona API key before continuing.",
                "daytona_api_key",
            ))
    }

    pub fn payload(&self) -> SandboxPayload {
        SandboxPayload {
            provider: self.provider.clone(),
            allow_local: self.allow_local,
            api_key: (self.provider == SandboxProvider::Daytona)
                .then(|| nonempty(self.api_key.trim()))
                .flatten(),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SandboxPayload {
    #[serde(serialize_with = "serialize_sandbox_provider")]
    pub provider: SandboxProvider,
    pub allow_local: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

fn serialize_sandbox_provider<S>(
    provider: &SandboxProvider,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(match provider {
        SandboxProvider::Docker => "docker",
        SandboxProvider::Daytona => "daytona",
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GithubForm {
    pub strategy: GithubStrategyForm,
    pub token: String,
    pub username: String,
    pub owner: GithubOwner,
    pub app_name: String,
    pub allowed_username: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GithubStrategyForm {
    #[default]
    Token,
    App,
}

impl GithubForm {
    pub fn hydrate(current: &Self, session: &Session) -> Self {
        let pristine = current == &Self::default();
        let mut form = current.clone();
        let Some(github) = &session.github else {
            if form.app_name.is_empty() {
                form.app_name = "Scarlett".into();
            }
            return form;
        };
        if pristine {
            form.strategy = match github.strategy {
                GithubStrategy::App => GithubStrategyForm::App,
                GithubStrategy::Token => GithubStrategyForm::Token,
            };
            if let Some(owner) = &github.owner {
                form.owner = owner.clone();
            }
        } else if matches!(&form.owner, GithubOwner::Org { slug } if slug.trim().is_empty()) {
            if let Some(owner @ GithubOwner::Org { .. }) = &github.owner {
                form.owner = owner.clone();
            }
        }
        if form.app_name.trim().is_empty() {
            form.app_name = github
                .app_name
                .as_ref()
                .filter(|name| !name.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| "Scarlett".into());
        }
        if form.allowed_username.is_empty() {
            form.allowed_username = github.allowed_username.clone().unwrap_or_default();
        }
        if form.username.is_empty() {
            form.username = github.username.clone().unwrap_or_default();
        }
        form
    }

    pub fn validation_error(&self) -> Option<ValidationError> {
        match self.strategy {
            GithubStrategyForm::Token if self.token.trim().is_empty() => {
                Some(ValidationError::new(
                    "Provide the GitHub token before continuing.",
                    "github_token",
                ))
            }
            GithubStrategyForm::App if matches!(&self.owner, GithubOwner::Org { slug } if slug.trim().is_empty()) => {
                Some(ValidationError::new(
                    "Enter the organization slug for the GitHub App.",
                    "github_org_slug",
                ))
            }
            GithubStrategyForm::App if self.app_name.trim().is_empty() => {
                Some(ValidationError::new(
                    "Enter the GitHub App name before continuing.",
                    "github_app_name",
                ))
            }
            GithubStrategyForm::App if self.allowed_username.trim().is_empty() => {
                Some(ValidationError::new(
                    "Enter the GitHub username that should be allowed to log in.",
                    "github_allowed_username",
                ))
            }
            _ => None,
        }
    }

    pub fn manifest_input(&self) -> Option<GithubManifestInput> {
        if self.strategy != GithubStrategyForm::App || self.validation_error().is_some() {
            return None;
        }
        Some(GithubManifestInput {
            owner: match &self.owner {
                GithubOwner::Personal => GithubOwner::Personal,
                GithubOwner::Org { slug } => GithubOwner::Org {
                    slug: slug.trim().into(),
                },
            },
            app_name: self.app_name.trim().into(),
            allowed_username: self.allowed_username.trim().into(),
        })
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GithubManifestInput {
    pub owner: GithubOwner,
    pub app_name: String,
    pub allowed_username: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub token: Option<String>,
    pub session: Option<Session>,
    pub loading: bool,
    pub session_error: Option<String>,
    pub save_error: Option<String>,
    pub submitting: bool,
    pub manual_token: String,
    pub canonical_url: String,
    pub provider_keys: BTreeMap<String, String>,
    pub object_store: ObjectStoreForm,
    pub sandbox: SandboxForm,
    pub github: GithubForm,
    pub finish: Option<Finish>,
    pub timed_out: bool,
    pub callback_error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            token: None,
            session: None,
            loading: false,
            session_error: None,
            save_error: None,
            submitting: false,
            manual_token: String::new(),
            canonical_url: String::new(),
            provider_keys: PROVIDERS
                .iter()
                .map(|provider| (provider.id.into(), String::new()))
                .collect(),
            object_store: ObjectStoreForm::default(),
            sandbox: SandboxForm::default(),
            github: GithubForm::default(),
            finish: None,
            timed_out: false,
            callback_error: None,
        }
    }
}

impl State {
    pub fn hydrate(&mut self, token: String, session: Session) {
        if self.canonical_url.is_empty() {
            self.canonical_url = session.canonical_url().into();
        }
        self.object_store = ObjectStoreForm::hydrate(&self.object_store, &session);
        self.sandbox = SandboxForm::hydrate(&self.sandbox, &session);
        self.github = GithubForm::hydrate(&self.github, &session);
        self.token = Some(token);
        self.session = Some(session);
        self.loading = false;
        self.session_error = None;
    }

    pub fn begin_session(&mut self, token: Option<String>) {
        self.token = token;
        self.session = None;
        self.loading = self.token.is_some();
        self.session_error = None;
    }

    pub fn session_failed(&mut self, message: String) {
        self.loading = false;
        self.session = None;
        self.session_error = Some(message);
    }

    pub fn validate_server(&self) -> Option<ValidationError> {
        self.canonical_url
            .trim()
            .is_empty()
            .then_some(ValidationError::new(
                "Enter the canonical server URL before continuing.",
                "canonical_url",
            ))
    }

    pub fn provider_inputs(&self) -> Vec<LlmProviderInput> {
        PROVIDERS
            .iter()
            .filter_map(|provider| {
                let api_key = self
                    .provider_keys
                    .get(provider.id)
                    .map(String::as_str)
                    .unwrap_or_default()
                    .trim();
                nonempty(api_key).map(|api_key| LlmProviderInput {
                    provider: provider.id.into(),
                    api_key,
                })
            })
            .collect()
    }

    pub fn validate_llm(&self) -> Option<ValidationError> {
        self.provider_inputs()
            .is_empty()
            .then_some(ValidationError::new(
                "Add at least one provider API key before continuing.",
                "anthropic",
            ))
    }

    pub fn llm_summary(session: Option<&Session>) -> String {
        let Some(llm) = session.and_then(|session| session.llm.as_ref()) else {
            return "Not configured".into();
        };
        if llm.providers.is_empty() {
            return "Skipped".into();
        }
        llm.providers
            .iter()
            .map(|provider| describe_provider(&provider.provider))
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn review_server_url(session: Option<&Session>) -> String {
        session
            .map(Session::canonical_url)
            .filter(|url| !url.is_empty())
            .unwrap_or("Unknown")
            .into()
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct LlmProviderInput {
    pub provider: String,
    pub api_key: String,
}

pub fn describe_provider(id: &str) -> String {
    PROVIDERS
        .iter()
        .find(|provider| provider.id == id)
        .map(|provider| provider.label.into())
        .unwrap_or_else(|| id.into())
}

pub fn github_callback_url(server_url: &str) -> String {
    format!("{}/auth/callback/github", server_url.trim_end_matches('/'))
}

pub fn github_callback_error(code: &str) -> String {
    match code {
        "missing-install-github-app-state" => "GitHub App setup could not resume because the install state was missing. Continue again to create a fresh handoff.",
        "missing-install-github-app-code" => "GitHub did not return the manifest conversion code Scarlett needed. Continue again to retry the GitHub App handoff.",
        "expired-install-github-app-state" => "GitHub App setup took too long and the temporary install state expired. Continue again to create a fresh handoff.",
        "invalid-install-github-app-state" => "GitHub App setup returned with the wrong install state. Continue again to restart the secure handoff.",
        "github-app-manifest-conversion-failed" => "GitHub App setup failed before Scarlett could save the app credentials. Continue again to retry the callback.",
        _ => "GitHub App setup failed. Continue again to retry.",
    }.into()
}

pub fn consume_query_parameter(url: &str, name: &str) -> (Option<String>, String) {
    let (mut values, sanitized) = consume_query_parameters(url, &[name]);
    (values.pop().flatten(), sanitized)
}

pub fn consume_query_parameters(url: &str, names: &[&str]) -> (Vec<Option<String>>, String) {
    let Some((base, rest)) = url.split_once('?') else {
        return (names.iter().map(|_| None).collect(), url.into());
    };
    let (query, fragment) = rest
        .split_once('#')
        .map_or((rest, ""), |(query, fragment)| (query, fragment));
    let mut values = names.iter().map(|_| None).collect::<Vec<_>>();
    let mut retained = Vec::new();
    for pair in query.split('&') {
        let (key, raw) = pair.split_once('=').unwrap_or((pair, ""));
        if let Some(index) = names.iter().position(|name| *name == key) {
            if let Some(value) = values.get_mut(index) {
                *value = Some(percent_decode(raw));
            }
        } else if !pair.is_empty() {
            retained.push(pair);
        }
    }
    let suffix = if retained.is_empty() {
        String::new()
    } else {
        format!("?{}", retained.join("&"))
    };
    let fragment = if fragment.is_empty() {
        String::new()
    } else {
        format!("#{fragment}")
    };
    (values, format!("{base}{suffix}{fragment}"))
}

#[cfg(target_arch = "wasm32")]
pub fn focus_field(field: &str) {
    use wasm_bindgen::JsCast;
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(field))
    {
        if let Some(element) = element.dyn_ref::<web_sys::HtmlElement>() {
            let _ = element.focus();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn focus_field(_field: &str) {}

fn percent_decode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

pub fn should_redirect_after_health_poll(status: u16, mode: Option<&str>) -> bool {
    (200..300).contains(&status) && matches!(mode, Some(mode) if mode != "install")
}

pub fn object_store_summary_rows(session: Option<&Session>) -> Vec<(String, String, bool)> {
    let Some(store) = session.and_then(|session| session.object_store.as_ref()) else {
        return vec![row("Object store", "Not configured")];
    };
    match store.provider {
        ObjectStoreProvider::Local => vec![
            row("Object store", "Local disk"),
            mono_row("Directory", store.root.as_deref().unwrap_or("Not set")),
        ],
        ObjectStoreProvider::S3 => vec![
            row("Object store", "AWS S3"),
            mono_row("Bucket", store.bucket.as_deref().unwrap_or("Not set")),
            mono_row("Region", store.region.as_deref().unwrap_or("Not set")),
            row(
                "Credentials",
                if store.credential_mode == Some(CredentialMode::AccessKey) {
                    "Access key"
                } else {
                    "Runtime credentials"
                },
            ),
            mono_row("Prefix", "artifacts/"),
        ],
    }
}

pub fn sandbox_summary_rows(session: Option<&Session>) -> Vec<(String, String, bool)> {
    let Some(sandbox) = session.and_then(|session| session.sandbox.as_ref()) else {
        return vec![row("Sandbox", "Not configured")];
    };
    match sandbox.provider {
        SandboxProvider::Docker => vec![row("Sandbox", "Docker")],
        SandboxProvider::Daytona => vec![
            row("Sandbox", "Daytona"),
            row(
                "Daytona API key",
                if sandbox.api_key_saved {
                    "Saved"
                } else {
                    "Not set"
                },
            ),
        ],
    }
}

pub fn github_summary_rows(session: Option<&Session>) -> Vec<(String, String, bool)> {
    let Some(github) = session.and_then(|session| session.github.as_ref()) else {
        return vec![row("GitHub", "Not configured")];
    };
    match github.strategy {
        GithubStrategy::Token => vec![
            row("GitHub connection", "Personal access token"),
            attributed_row("User", github.username.as_deref()),
        ],
        GithubStrategy::App => {
            let server_url = State::review_server_url(session);
            vec![
                row("GitHub connection", "GitHub App"),
                row(
                    "App owner",
                    &github
                        .owner
                        .as_ref()
                        .map(GithubOwner::description)
                        .unwrap_or_else(|| "Personal account".into()),
                ),
                attributed_row("Allowed user", github.allowed_username.as_deref()),
                mono_row("GitHub callback URL", &github_callback_url(&server_url)),
            ]
        }
    }
}

fn row(label: &str, value: &str) -> (String, String, bool) {
    (label.into(), value.into(), false)
}

fn mono_row(label: &str, value: &str) -> (String, String, bool) {
    (label.into(), value.into(), true)
}

fn attributed_row(label: &str, value: Option<&str>) -> (String, String, bool) {
    value
        .filter(|value| !value.is_empty())
        .map(|value| mono_row(label, &format!("@{value}")))
        .unwrap_or_else(|| row(label, "Not set"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(json: &str) -> Session {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn hydration_uses_saved_values_and_never_returns_credentials() {
        let session = session(
            r#"{"completed_steps":["server"],"server":{"canonical_url":"https://saved.example"},"prefill":{"canonical_url":"https://detected.example","object_store_local_root":"/var/lib/run_api"},"object_store":{"provider":"s3","bucket":"artifacts","region":"us-east-1","credential_mode":"access_key","manual_credentials_saved":true},"sandbox":{"provider":"daytona","api_key_saved":true},"llm":{"providers":[]},"github":{"strategy":"app","owner":{"kind":"org","slug":"acme"},"app_name":"Scarlett","allowed_username":"octocat"}}"#,
        );
        assert_eq!(session.canonical_url(), "https://saved.example");
        assert!(session.completed("server"));
        let mut state = State::default();
        state.hydrate("token".into(), session);
        assert_eq!(state.canonical_url, "https://saved.example");
        assert_eq!(state.object_store.bucket, "artifacts");
        assert!(state.object_store.manual_credentials_saved);
        assert!(state.object_store.access_key_id.is_empty());
        assert!(state.sandbox.api_key_saved);
        assert_eq!(state.github.allowed_username, "octocat");
        assert_eq!(State::llm_summary(state.session.as_ref()), "Skipped");
    }

    #[test]
    fn server_validation_trims_the_url() {
        let mut state = State::default();
        state.canonical_url = "  \n".into();
        assert_eq!(
            state.validate_server(),
            Some(ValidationError::new(
                "Enter the canonical server URL before continuing.",
                "canonical_url",
            ))
        );
        state.canonical_url = "  https://run_api.example.com  ".into();
        assert_eq!(state.validate_server(), None);
    }

    #[test]
    fn object_store_validation_and_payloads_match_upstream() {
        let mut form = ObjectStoreForm::default();
        assert_eq!(
            form.validation_error().unwrap().field,
            "object_store_local_root"
        );
        form.provider = ObjectStoreProvider::S3;
        assert_eq!(
            form.validation_error().unwrap().field,
            "object_store_bucket"
        );
        form.bucket = "bucket".into();
        assert_eq!(
            form.validation_error().unwrap().field,
            "object_store_region"
        );
        form.region = "region".into();
        form.credential_mode = CredentialMode::AccessKey;
        assert_eq!(form.validation_error().unwrap().field, "aws_access_key_id");
        form.access_key_id = "id".into();
        assert_eq!(
            form.validation_error().unwrap().field,
            "aws_secret_access_key"
        );
        form.secret_access_key = "secret-test-value".into();
        assert_eq!(form.validation_error(), None);
        assert_eq!(
            serde_json::to_value(form.payload()).unwrap(),
            serde_json::json!({"provider":"s3","bucket":"bucket","region":"region","credential_mode":"access_key","access_key_id":"id","secret_access_key":"secret-test-value"})
        );
        form.credential_mode = CredentialMode::Runtime;
        assert_eq!(
            serde_json::to_value(form.payload()).unwrap(),
            serde_json::json!({"provider":"s3","bucket":"bucket","region":"region","credential_mode":"runtime"})
        );
        form = ObjectStoreForm {
            local_root: " /srv/artifacts ".into(),
            ..ObjectStoreForm::default()
        };
        assert_eq!(
            serde_json::to_value(form.payload()).unwrap(),
            serde_json::json!({"provider":"local","root":"/srv/artifacts"})
        );
    }

    #[test]
    fn saved_object_store_credentials_can_be_kept_or_replaced() {
        let mut form = ObjectStoreForm {
            provider: ObjectStoreProvider::S3,
            bucket: "bucket".into(),
            region: "region".into(),
            credential_mode: CredentialMode::AccessKey,
            manual_credentials_saved: true,
            ..ObjectStoreForm::default()
        };
        assert_eq!(form.validation_error(), None);
        assert_eq!(
            serde_json::to_value(form.payload()).unwrap(),
            serde_json::json!({"provider":"s3","bucket":"bucket","region":"region","credential_mode":"access_key"})
        );
        form.access_key_id = "new-id".into();
        assert_eq!(
            form.validation_error().unwrap().field,
            "aws_secret_access_key"
        );
    }

    #[test]
    fn sandbox_validation_and_payload_preserve_saved_keys() {
        let mut form = SandboxForm {
            provider: SandboxProvider::Daytona,
            ..SandboxForm::default()
        };
        assert_eq!(
            form.validation_error(),
            Some(ValidationError::new(
                "Enter the Daytona API key before continuing.",
                "daytona_api_key",
            ))
        );
        form.api_key_saved = true;
        assert_eq!(form.validation_error(), None);
        assert_eq!(
            serde_json::to_value(form.payload()).unwrap(),
            serde_json::json!({"provider":"daytona","allow_local":true})
        );
        form.api_key = "secret-test-value".into();
        form.allow_local = false;
        assert_eq!(
            serde_json::to_value(form.payload()).unwrap(),
            serde_json::json!({"provider":"daytona","allow_local":false,"api_key":"secret-test-value"})
        );
        let docker = SandboxForm {
            api_key: "secret-test-value".into(),
            ..SandboxForm::default()
        };
        assert_eq!(
            serde_json::to_value(docker.payload()).unwrap(),
            serde_json::json!({"provider":"docker","allow_local":true})
        );
    }

    #[test]
    fn llm_inputs_exclude_blank_providers_and_validate_all_blank() {
        let mut state = State::default();
        assert_eq!(
            state.validate_llm(),
            Some(ValidationError::new(
                "Add at least one provider API key before continuing.",
                "anthropic",
            ))
        );
        state
            .provider_keys
            .insert("anthropic".into(), " sk-ant-test ".into());
        state.provider_keys.insert("gemini".into(), "  ".into());
        assert_eq!(state.validate_llm(), None);
        assert_eq!(
            state.provider_inputs(),
            vec![LlmProviderInput {
                provider: "anthropic".into(),
                api_key: state.provider_keys["anthropic"].trim().into(),
            }]
        );
    }

    #[test]
    fn invalid_github_app_has_no_manifest() {
        let mut form = GithubForm::default();
        form.strategy = GithubStrategyForm::App;
        form.app_name.clear();
        form.allowed_username = "octocat".into();
        assert!(form.manifest_input().is_none());
    }

    #[test]
    fn github_validation_and_manifest_match_both_strategies() {
        let mut form = GithubForm::default();
        assert_eq!(
            form.validation_error(),
            Some(ValidationError::new(
                "Provide the GitHub token before continuing.",
                "github_token",
            ))
        );
        form.strategy = GithubStrategyForm::App;
        form.app_name = "Scarlett".into();
        form.owner = GithubOwner::Org { slug: " ".into() };
        assert_eq!(
            form.validation_error(),
            Some(ValidationError::new(
                "Enter the organization slug for the GitHub App.",
                "github_org_slug",
            ))
        );
        form.owner = GithubOwner::Org {
            slug: " acme ".into(),
        };
        assert_eq!(
            form.validation_error(),
            Some(ValidationError::new(
                "Enter the GitHub username that should be allowed to log in.",
                "github_allowed_username",
            ))
        );
        form.allowed_username = " octocat ".into();
        assert_eq!(form.validation_error(), None);
        assert_eq!(
            serde_json::to_value(form.manifest_input().unwrap()).unwrap(),
            serde_json::json!({"owner":{"kind":"org","slug":"acme"},"app_name":"Scarlett","allowed_username":"octocat"})
        );
    }

    #[test]
    fn review_rows_cover_empty_and_complete_states() {
        let empty = session(r#"{"prefill":{"canonical_url":"","object_store_local_root":""}}"#);
        assert_eq!(State::review_server_url(Some(&empty)), "Unknown");
        assert_eq!(
            object_store_summary_rows(Some(&empty))[0].1,
            "Not configured"
        );
        assert_eq!(sandbox_summary_rows(Some(&empty))[0].1, "Not configured");
        assert_eq!(github_summary_rows(Some(&empty))[0].1, "Not configured");
        let complete = session(
            r#"{"server":{"canonical_url":"https://run_api.example///"},"object_store":{"provider":"s3","bucket":"bucket","region":"region","credential_mode":"access_key"},"sandbox":{"provider":"daytona","api_key_saved":true},"github":{"strategy":"app","owner":{"kind":"personal"},"allowed_username":"octocat"},"prefill":{"canonical_url":"","object_store_local_root":""}}"#,
        );
        assert_eq!(
            github_summary_rows(Some(&complete)),
            vec![
                row("GitHub connection", "GitHub App"),
                row("App owner", "Personal account"),
                mono_row("Allowed user", "@octocat"),
                mono_row(
                    "GitHub callback URL",
                    "https://run_api.example/auth/callback/github"
                )
            ]
        );
        assert!(sandbox_summary_rows(Some(&complete)).contains(&row("Daytona API key", "Saved")));
        assert!(
            object_store_summary_rows(Some(&complete)).contains(&mono_row("Prefix", "artifacts/"))
        );
    }

    #[test]
    fn callback_errors_and_query_scrubbing_match_upstream() {
        assert_eq!(
            github_callback_error("expired-install-github-app-state"),
            "GitHub App setup took too long and the temporary install state expired. Continue again to create a fresh handoff."
        );
        assert_eq!(
            github_callback_error("unknown"),
            "GitHub App setup failed. Continue again to retry."
        );
        assert_eq!(
            consume_query_parameter("/install/github/done?token=secret-test-value&x=1", "token"),
            (
                Some("secret-test-value".into()),
                "/install/github/done?x=1".into()
            )
        );
        assert_eq!(
            consume_query_parameter("/install/github?error=bad", "error"),
            (Some("bad".into()), "/install/github".into())
        );
        assert_eq!(
            consume_query_parameter("/install/github?token=secret-test-value#done", "token"),
            (
                Some("secret-test-value".into()),
                "/install/github#done".into()
            )
        );
    }

    #[test]
    fn callback_credentials_and_errors_are_removed_together() {
        let token = ["secret", "test", "value"].concat();
        assert_eq!(
            consume_query_parameters(
                &format!("/install/github?token={token}&error=bad&keep=1"),
                &["token", "error"],
            ),
            (
                vec![Some(token), Some("bad".into())],
                "/install/github?keep=1".into(),
            )
        );
    }

    #[test]
    fn github_hydration_preserves_app_drafts() {
        let current = GithubForm {
            strategy: GithubStrategyForm::App,
            owner: GithubOwner::Org {
                slug: "draft-org".into(),
            },
            app_name: "Draft app".into(),
            allowed_username: "draft-user".into(),
            ..GithubForm::default()
        };
        let saved = session(
            r#"{"github":{"strategy":"app","owner":{"kind":"org","slug":"saved-org"},"app_name":"Saved app","allowed_username":"saved-user"}}"#,
        );
        assert_eq!(GithubForm::hydrate(&current, &saved), current);
        assert_eq!(GithubForm::hydrate(&current, &Session::default()), current);
    }

    #[test]
    fn hydration_preserves_secret_drafts_across_refreshes() {
        let session = session(
            r#"{"server":{"canonical_url":"https://saved.example"},"object_store":{"provider":"local","root":"/srv/artifacts"},"sandbox":{"provider":"daytona","api_key_saved":true},"github":{"strategy":"token","username":"octocat"}}"#,
        );
        let sandbox_draft = ["daytona", "draft"].join("-");
        let github_draft = ["github", "draft"].join("-");
        let mut state = State::default();
        state.canonical_url = "https://draft.example".into();
        state.object_store.local_root = "/draft/artifacts".into();
        state.sandbox.api_key = sandbox_draft.clone();
        state.github.token = github_draft.clone();
        state.hydrate("token".into(), session);
        assert_eq!(state.canonical_url, "https://draft.example");
        assert_eq!(state.object_store.local_root, "/draft/artifacts");
        assert_eq!(state.sandbox.api_key, sandbox_draft);
        assert_eq!(state.github.token, github_draft);
        assert_eq!(state.github.username, "octocat");
    }

    #[test]
    fn health_poll_requires_success_and_a_mode_other_than_install() {
        assert!(!should_redirect_after_health_poll(200, Some("install")));
        assert!(should_redirect_after_health_poll(200, Some("normal")));
        assert!(!should_redirect_after_health_poll(200, None));
        assert!(!should_redirect_after_health_poll(204, None));
        assert!(!should_redirect_after_health_poll(503, Some("normal")));
    }

    #[test]
    fn refreshing_the_session_preserves_the_session_and_unsaved_choices() {
        let mut state = State::default();
        state.begin_session(Some("token".into()));
        state.hydrate(
            "token".into(),
            session(r#"{"object_store":{"provider":"local","root":"/srv/artifacts"}}"#),
        );
        state.object_store.provider = ObjectStoreProvider::S3;
        state.object_store.credential_mode = CredentialMode::AccessKey;
        state.object_store.access_key_id = "draft-id".into();
        state.hydrate(
            "token".into(),
            session(r#"{"object_store":{"provider":"s3","bucket":"saved-bucket","region":"saved-region","credential_mode":"runtime","manual_credentials_saved":true}}"#),
        );
        assert!(state.session.is_some());
        assert_eq!(state.object_store.provider, ObjectStoreProvider::S3);
        assert_eq!(
            state.object_store.credential_mode,
            CredentialMode::AccessKey
        );
        assert_eq!(state.object_store.access_key_id, "draft-id");
        assert!(state.object_store.manual_credentials_saved);
        assert!(state.object_store.secret_access_key.is_empty());
    }

    #[test]
    fn session_errors_retain_the_entered_token_for_retry() {
        let mut state = State::default();
        state.begin_session(Some("bad-token".into()));
        assert!(state.loading);
        state.session_failed("Invalid install token".into());
        assert_eq!(state.token.as_deref(), Some("bad-token"));
        assert_eq!(
            state.session_error.as_deref(),
            Some("Invalid install token")
        );
        assert!(!state.loading);
    }
}
