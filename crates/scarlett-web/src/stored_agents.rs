mod mutations;

use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::Deserialize;

use crate::{
    agent_approvals::{AgentApprovals, ApprovalQueue, ApprovalScope, use_approval_queue},
    api, pages::live_chats::stream::{self as native_stream, StreamTurn, StreamUpdate},
    routes::Route, shell::ErrorNotice,
};
use mutations::{Change, CreateAgent, DeleteAgent, Selection};

const AGENTS: &str = "/api/stored/agents";
const AGENT_PAGE_SIZE: u32 = 100;
const VERSION_PAGE_SIZE: u32 = 20;
const MAX_INSTRUCTIONS_CHARS: usize = 32_000;
const MAX_MODEL_CHARS: usize = 256;
const MAX_PROMPT_CHARS: usize = 8_192;

#[cfg(target_arch = "wasm32")]
const PREVIEW_AGENT_KEY: &str = "scarlett.stored-agent-preview.agent";

#[cfg(target_arch = "wasm32")]
fn remember_preview_agent(agent: Option<&str>) {
    if let Some(storage) = web_sys::window().and_then(|window| window.session_storage().ok().flatten()) {
        let _ = match agent {
            Some(agent) => storage.set_item(PREVIEW_AGENT_KEY, agent),
            None => storage.remove_item(PREVIEW_AGENT_KEY),
        };
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn remember_preview_agent(_agent: Option<&str>) {}

fn remembered_preview_agent() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()?.session_storage().ok().flatten()?.get_item(PREVIEW_AGENT_KEY).ok().flatten()
            .filter(|id| !id.is_empty() && id.len() <= 512)
    }
    #[cfg(not(target_arch = "wasm32"))]
    { None }
}


#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Agent {
    id: String,
    name: Option<String>,
    status: Option<String>,
    active_version_id: Option<String>,
}

#[derive(Deserialize)]
struct AgentList {
    agents: Vec<Agent>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Version {
    id: String,
    version_number: Option<u32>,
    change_message: Option<String>,
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct VersionList {
    versions: Vec<Version>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentReadback {
    active_version_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Activation {
    active_version_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct AgentConfig {
    id: String,
    instructions: serde_json::Value,
    model: serde_json::Value,
    active_version_id: Option<String>,
    resolved_version_id: Option<String>,
}

impl AgentConfig {
    fn editable_fields(&self) -> Result<(&str, &str), String> {
        let instructions = self
            .instructions
            .as_str()
            .ok_or_else(|| "Only plain-text instructions can be edited here.".to_owned())?;
        let model = self
            .model
            .as_object()
            .filter(|fields| fields.len() == 2)
            .filter(|fields| {
                fields.get("provider").and_then(serde_json::Value::as_str) == Some("openai")
            })
            .and_then(|fields| fields.get("name"))
            .and_then(serde_json::Value::as_str)
            .filter(|model| {
                !model.is_empty()
                    && model.len() <= MAX_MODEL_CHARS
                    && model
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
            })
            .ok_or_else(|| {
                "Only stored agents using a supported OpenAI model ID can be edited here."
                    .to_owned()
            })?;
        if instructions.chars().count() > MAX_INSTRUCTIONS_CHARS {
            return Err(format!(
                "Instructions must be at most {MAX_INSTRUCTIONS_CHARS} characters."
            ));
        }
        Ok((instructions, model))
    }
}

async fn agents() -> Result<Vec<Agent>, api::ApiError> {
    let response: AgentList = api::get(&format!(
        "{AGENTS}?status=published&page=0&perPage={AGENT_PAGE_SIZE}"
    ))
    .await?;
    Ok(response.agents)
}

async fn load_versions(agent_id: &str) -> Result<Vec<Version>, api::ApiError> {
    let url = format!(
        "{AGENTS}/{}/versions?page=0&perPage={VERSION_PAGE_SIZE}",
        api::encode(agent_id)
    );
    let response: VersionList = api::get(&url).await?;
    Ok(response.versions)
}

async fn load_draft(agent_id: &str) -> Result<AgentConfig, String> {
    let url = format!("{AGENTS}/{}?status=draft", api::encode(agent_id));
    let config: AgentConfig = api::get(&url).await.map_err(|error| error.to_string())?;
    if config.id != agent_id {
        return Err("The server returned settings for a different stored agent.".into());
    }
    config.editable_fields()?;
    Ok(config)
}

async fn save_draft(
    agent_id: &str,
    instructions: &str,
    model: &str,
) -> Result<AgentConfig, String> {
    validate_editor(instructions, model)?;
    let draft_url = format!("{AGENTS}/{}?status=draft", api::encode(agent_id));
    let current_config: AgentConfig = api::get(&draft_url)
        .await
        .map_err(|error| error.to_string())?;
    if current_config.id != agent_id {
        return Err("The server returned settings for a different stored agent.".into());
    }
    let (old_instructions, old_model) = current_config.editable_fields()?;

    if old_instructions != instructions || old_model != model {
        let url = format!("{AGENTS}/{}", api::encode(agent_id));
        let response = Request::patch(&url)
            .header("accept", "application/json")
            .json(&serde_json::json!({
                "instructions": instructions,
                "model": {"provider":"openai","name":model},
                "changeMessage": "Edited in Scarlett"
            }))
            .map_err(|error| error.to_string())?
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let _: AgentConfig = api::decode(response)
            .await
            .map_err(|error| error.to_string())?;
    }

    let draft: AgentConfig = api::get(&draft_url)
        .await
        .map_err(|error| format!("Draft was saved, but settings readback failed: {error}"))?;
    if draft.id != agent_id
        || draft.editable_fields().ok() != Some((instructions, model))
        || draft
            .resolved_version_id
            .as_deref()
            .is_none_or(str::is_empty)
        || (old_instructions != instructions || old_model != model)
            && draft.resolved_version_id == current_config.resolved_version_id
    {
        return Err("Draft settings could not be confirmed by reading the stored agent.".into());
    }

    let published_url = format!("{AGENTS}/{}?status=published", api::encode(agent_id));
    let published: AgentReadback = api::get(&published_url).await.map_err(|error| {
        format!("Draft was saved, but published-version readback failed: {error}")
    })?;
    if published.active_version_id != current_config.active_version_id {
        return Err(
            "Draft was saved, but the published active version changed unexpectedly.".into(),
        );
    }
    Ok(draft)
}

fn draft_preview_error(
    editor_state: Option<&Result<AgentConfig, String>>,
    instructions: &str,
    model: &str,
) -> Option<&'static str> {
    let Some(Ok(config)) = editor_state else {
        return Some("Wait for draft settings to load before previewing.");
    };
    let Ok((saved_instructions, saved_model)) = config.editable_fields() else {
        return Some("This draft cannot be previewed until its settings are editable.");
    };
    if config
        .resolved_version_id
        .as_deref()
        .is_none_or(str::is_empty)
    {
        return Some("This draft has no saved version to preview.");
    }
    (saved_instructions != instructions || saved_model != model)
        .then_some("Save your instruction and model changes before previewing the draft.")
}

fn validate_editor(instructions: &str, model: &str) -> Result<(), String> {
    if instructions.chars().count() > MAX_INSTRUCTIONS_CHARS {
        return Err(format!(
            "Instructions must be at most {MAX_INSTRUCTIONS_CHARS} characters."
        ));
    }
    if model.is_empty()
        || model.len() > MAX_MODEL_CHARS
        || !model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    {
        return Err("Enter a valid OpenAI model ID (up to 256 ASCII characters).".into());
    }
    Ok(())
}

async fn activate(agent_id: &str, version_id: &str) -> Result<(), String> {
    let url = format!(
        "{AGENTS}/{}/versions/{}/activate",
        api::encode(agent_id),
        api::encode(version_id)
    );
    let result: Activation = api::post_bare(&url)
        .await
        .map_err(|error| error.to_string())?;
    if result.active_version_id != version_id {
        return Err("The server returned a different active version than the one selected.".into());
    }
    let url = format!("{AGENTS}/{}?status=published", api::encode(agent_id));
    let agent: AgentReadback = api::get(&url)
        .await
        .map_err(|error| format!("Activation was accepted, but readback failed: {error}"))?;
    if agent.active_version_id.as_deref() != Some(version_id) {
        return Err("Activation could not be confirmed by reading the stored agent.".into());
    }
    Ok(())
}

async fn preview(
    agent_id: &str,
    prompt: &str,
    draft_version_id: Option<&str>,
    mut on_text: impl FnMut(&str),
) -> Result<StreamTurn, String> {
    if prompt.trim().is_empty() {
        return Err("Enter a prompt before starting a preview.".into());
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(format!(
            "Prompt must be at most {MAX_PROMPT_CHARS} characters."
        ));
    }
    let url = format!("/api/agents/{}/stream", api::encode(agent_id));
    let body = if let Some(version_id) = draft_version_id {
        serde_json::json!({"messages":prompt,"versions":{"agents":{(agent_id):{"versionId":version_id,"status":"draft"}}}})
    } else {
        serde_json::json!({"messages":prompt})
    };
    native_stream::preview(&url, &body, |update| {
        if let StreamUpdate::Text(text) = update { on_text(&text); }
    }).await.map_err(|error| error.to_string())
}

#[derive(Clone, Copy)]
struct AgentPanel {
    catalog: Resource<Result<Vec<Agent>, api::ApiError>>,
    selected: Signal<Selection>,
    versions_state: Signal<Option<Result<Vec<Version>, String>>>,
    busy: Signal<bool>,
    notice: Signal<Option<Result<String, String>>>,
    versions_request: Signal<u64>,
    editor_open: Signal<bool>,
    editor_state: Signal<Option<Result<AgentConfig, String>>>,
    instructions: Signal<String>,
    model: Signal<String>,
    editor_error: Signal<Option<String>>,
    prompt: Signal<String>,
    preview_output: Signal<String>,
    preview_status: Signal<Option<Result<String, String>>>,
    draft_preview_output: Signal<String>,
    draft_preview_status: Signal<Option<Result<String, String>>>,
    preview_busy: Signal<bool>,
    approvals: ApprovalQueue,
    draft_active: Signal<bool>,
}
impl AgentPanel {
    fn preview_result(self, result: Result<StreamTurn, String>, mut status: Signal<Option<Result<String, String>>>, completed: &str) {
        match result {
            Ok(turn) if !turn.pending.is_empty() => {
                self.approvals.paused(turn.pending);
                status.set(Some(Ok("Waiting for tool approval.".into())));
            }
            Ok(_) => status.set(Some(Ok(completed.to_owned()))),
            Err(error) => {
                status.set(Some(Err(error)));
                self.approvals.refresh();
            }
        }
    }

    fn resume_preview(self, text: String, finished: bool) {
        let (mut output, mut status) = if *self.draft_active.peek() {
            (self.draft_preview_output, self.draft_preview_status)
        } else {
            (self.preview_output, self.preview_status)
        };
        output.write().push_str(&text);
        if finished { status.set(Some(Ok("Preview completed.".into()))); }
    }

    fn fetch_draft(self, agent_id: String) {
        let Self {
            selected,
            mut editor_state,
            mut instructions,
            mut model,
            ..
        } = self;
        editor_state.set(None);
        spawn(async move {
            let result = load_draft(&agent_id).await;
            if selected.read().as_deref() == Some(agent_id.as_str()) {
                if let Ok(config) = &result
                    && let Ok((saved_instructions, saved_model)) = config.editable_fields()
                {
                    instructions.set(saved_instructions.to_owned());
                    model.set(saved_model.to_owned());
                }
                editor_state.set(Some(result));
            }
        });
    }
    fn picker(self) -> Element {
        let Self {
            catalog,
            mut selected,
            mut versions_state,
            busy,
            mut notice,
            mut versions_request,
            mut editor_open,
            mut editor_state,
            mut editor_error,
            mut preview_output,
            mut preview_status,
            mut draft_preview_output,
            mut draft_preview_status,
            preview_busy,
            ..
        } = self;
        rsx! {
        match &*catalog.read() {
            None => rsx! { p { role: "status", "Loading stored agents…" } },
            Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load stored agents: {error}") } },
            Some(Ok(agents)) if agents.is_empty() => rsx! { p { "No published stored agents found." } },
            Some(Ok(agents)) => rsx! {
                ul { class: "factory-picker-list",
                    for agent in agents.iter().take(AGENT_PAGE_SIZE as usize) {
                        li { key: "{agent.id}", "data-agent-id": "{agent.id}",
                            button {
                                r#type: "button",
                                disabled: busy() || preview_busy() || (selected.peek().as_deref().is_some() && self.approvals.is_busy()),
                                aria_pressed: selected.read().as_deref() == Some(agent.id.as_str()),
                                onclick: {
                                    let id = agent.id.clone();
                                    move |_| {
                                        if busy() || preview_busy() || (selected.peek().as_deref().is_some() && self.approvals.is_busy()) { return; }
                                        if selected.peek().as_deref() == Some(id.as_str()) {
                                            self.approvals.refresh();
                                            return;
                                        }
                                        let request = versions_request() + 1;
                                        versions_request.set(request);
                                        self.approvals.reset();
                                        remember_preview_agent(Some(&id));
                                        selected.write().select(id.clone());
                                        versions_state.set(None);
                                        notice.set(None);
                                        editor_open.set(false);
                                        editor_state.set(None);
                                        editor_error.set(None);
                                        preview_output.set(String::new());
                                        preview_status.set(None);
                                        draft_preview_output.set(String::new());
                                        draft_preview_status.set(None);
                                        let id = id.clone();
                                        spawn(async move {
                                            let result = load_versions(&id).await.map_err(|error| error.to_string());
                                            if versions_request() == request && selected.read().as_deref() == Some(id.as_str()) {
                                                versions_state.set(Some(result));
                                            }
                                        });
                                    }
                                },
                                "{agent.name.as_deref().unwrap_or(&agent.id)}",
                                if agent.status.as_deref() == Some("published") { " · published" }
                            }
                        }
                    }
                }
            },
        }
        }
    }
    fn settings(self, agent_id: String) -> Element {
        let Self {
            busy,
            mut editor_open,
            editor_state,
            mut editor_error,
            preview_busy,
            ..
        } = self;
        rsx! {
            section { class: "stored-agent-editor factory-details-form", "aria-label": "Stored agent settings",
                button {
                    r#type: "button",
                    disabled: busy() || preview_busy(),
                    aria_expanded: editor_open(),
                    onclick: {
                        let agent_id = agent_id.clone();
                        move |_| {
                            if busy() || preview_busy() { return; }
                            if editor_open() {
                                editor_open.set(false);
                            } else {
                                editor_open.set(true);
                                editor_error.set(None);
                                self.fetch_draft(agent_id.clone());
                            }
                        }
                    },
                    if editor_open() { "Close settings editor" } else { "Edit settings" }
                }
                if editor_open() {
                    match editor_state.read().as_ref() {
                        None => rsx! { p { role: "status", "Loading draft settings…" } },
                        Some(Err(error)) => rsx! {
                            ErrorNotice { message: format!("Could not edit this stored agent: {error}") }
                            button {
                                r#type: "button",
                                disabled: busy(),
                                onclick: {
                                    let agent_id = agent_id.clone();
                                    move |_| {
                                        self.fetch_draft(agent_id.clone());
                                    }
                                },
                                "Retry loading settings"
                            }
                        },
                        Some(Ok(config)) => match config.editable_fields() {
                            Err(error) => rsx! { ErrorNotice { message: error.to_owned() } },
                            Ok(_) => self.edit_fields(agent_id.clone()),
                        },
                    }
                }
            }
        }
    }
    fn save_settings(self, agent_id: String) {
        let Self {
            selected,
            mut versions_state,
            mut busy,
            mut notice,
            mut versions_request,
            mut editor_state,
            instructions,
            model,
            mut editor_error,
            ..
        } = self;

        if busy() {
            return;
        }
        busy.set(true);
        editor_error.set(None);

        let instructions = instructions();
        let model = model();
        spawn(async move {
            match save_draft(&agent_id, &instructions, &model).await {
                Ok(config) => {
                    if selected.read().as_deref() == Some(agent_id.as_str()) {
                        editor_state.set(Some(Ok(config)));
                        editor_error.set(None);
                        notice.set(Some(Ok("Draft settings saved and confirmed by readback. The published version remains unchanged.".into())));
                        versions_state.set(None);
                        let request = versions_request() + 1;
                        versions_request.set(request);
                        let agent_id = agent_id.clone();
                        spawn(async move {
                            let result = load_versions(&agent_id)
                                .await
                                .map_err(|error| error.to_string());
                            if versions_request() == request
                                && selected.read().as_deref() == Some(agent_id.as_str())
                            {
                                versions_state.set(Some(result));
                            }
                        });
                    }
                }
                Err(error) => editor_error.set(Some(error)),
            }
            busy.set(false);
        });
    }
    fn edit_fields(self, agent_id: String) -> Element {
        let Self {
            busy,
            mut instructions,
            mut model,
            editor_error,
            ..
        } = self;
        rsx! {
            p { "Changes save as a durable draft. The published active version is not changed." }
            label { r#for: "stored-agent-instructions", "Instructions" }
            textarea {
                id: "stored-agent-instructions",
                name: "instructions",
                rows: 8,
                maxlength: MAX_INSTRUCTIONS_CHARS,
                disabled: busy(),
                value: "{instructions}",
                oninput: move |event| instructions.set(event.value()),
            }
            label { r#for: "stored-agent-model", "OpenAI model ID" }
            input {
                id: "stored-agent-model",
                name: "model",
                r#type: "text",
                maxlength: MAX_MODEL_CHARS,
                required: true,
                disabled: busy(),
                value: "{model}",
                oninput: move |event| model.set(event.value()),
            }
            button {
                r#type: "button",
                disabled: busy(),
                onclick: move |_| self.save_settings(agent_id.clone()),
                if busy() { "Saving draft…" } else { "Save draft" }
            }
            if let Some(error) = editor_error.read().as_ref() {
                ErrorNotice { message: error.clone() }
            }
        }
    }
    fn published_preview(self, agent_id: String) -> Element {
        let Self {
            selected,
            busy,
            mut prompt,
            mut preview_output,
            mut preview_status,
            mut preview_busy,
            ..
        } = self;
        rsx! {
            section { class: "stored-agent-preview session-composer", "aria-label": "Stored agent preview",
                h3 { "Preview published agent" }
                p { "This sends a real request to the selected published agent. Preview messages are not saved." }
                label { r#for: "stored-agent-preview-prompt", "Prompt" }
                textarea {
                    id: "stored-agent-preview-prompt",
                    name: "prompt",
                    rows: 4,
                    maxlength: MAX_PROMPT_CHARS,
                    disabled: preview_busy(),
                    value: "{prompt}",
                    oninput: move |event| prompt.set(event.value()),
                }
                button {
                    r#type: "button",
                    disabled: preview_busy() || busy() || self.approvals.is_blocked() || prompt().trim().is_empty(),
                    onclick: {
                        let agent_id = agent_id.clone();
                        move |_| {
                            if preview_busy() || busy() || self.approvals.is_blocked() { return; }
                            let mut draft_active = self.draft_active;
                            draft_active.set(false);
                            preview_busy.set(true);
                            preview_output.set(String::new());
                            preview_status.set(None);
                            let agent_id = agent_id.clone();
                            let prompt = prompt();
                            spawn(async move {
                                let result = preview(&agent_id, &prompt, None, |text| {
                                    preview_output.write().push_str(text);
                                }).await;
                                if selected.read().as_deref() == Some(agent_id.as_str()) {
                                    self.preview_result(result, preview_status, "Preview completed.");
                                }
                                preview_busy.set(false);
                            });
                        }
                    },
                    if preview_busy() { "Streaming preview…" } else { "Send preview" }
                }
                if preview_busy() {
                    p { role: "status", "Receiving response from the stored agent…" }
                }
                if !preview_output().is_empty() {
                    pre { id: "stored-agent-preview-output", "aria-live": "polite", "{preview_output}" }
                }
                if let Some(Ok(message)) = preview_status.read().as_ref() {
                    p { role: "status", "{message}" }
                }
                if let Some(Err(message)) = preview_status.read().as_ref() {
                    ErrorNotice { message: format!("Preview did not complete: {message}") }
                }
            }
        }
    }
    fn start_draft_preview(self, agent_id: String) {
        let Self {
            selected,
            busy,
            editor_state,
            instructions,
            model,
            prompt,
            mut draft_preview_output,
            mut draft_preview_status,
            mut preview_busy,
            ..
        } = self;

        if preview_busy() || busy() || self.approvals.is_blocked() {
            return;
        }
        let mut draft_active = self.draft_active;
        draft_active.set(true);
        preview_busy.set(true);
        draft_preview_output.set(String::new());
        draft_preview_status.set(None);
        if let Some(error) =
            draft_preview_error(editor_state.read().as_ref(), &instructions(), &model())
        {
            draft_preview_status.set(Some(Err(error.into())));
            preview_busy.set(false);
            return;
        }

        let prompt = prompt();
        let version_id = editor_state
            .read()
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|config| config.resolved_version_id.clone());
        let Some(version_id) = version_id.filter(|id| !id.is_empty()) else {
            draft_preview_status.set(Some(Err(
                "This draft has no saved version to preview.".into()
            )));
            preview_busy.set(false);
            return;
        };
        spawn(async move {
            let result = preview(&agent_id, &prompt, Some(&version_id), |text| {
                draft_preview_output.write().push_str(text);
            })
            .await;
            if selected.read().as_deref() == Some(agent_id.as_str()) {
                self.preview_result(result, draft_preview_status, "Draft preview completed.");
            }
            preview_busy.set(false);
        });
    }
    fn draft_preview(self, agent_id: String) -> Element {
        let Self {
            busy,
            mut prompt,
            draft_preview_output,
            draft_preview_status,
            preview_busy,
            ..
        } = self;
        rsx! {
            section { class: "stored-agent-preview session-composer", "aria-label": "Stored agent draft preview",
                h3 { "Preview saved draft" }
                p { "Save settings first, then send a real request using the durable draft. Preview messages are not saved." }
                label { r#for: "stored-agent-draft-preview-prompt", "Prompt" }
                textarea {
                    id: "stored-agent-draft-preview-prompt",
                    name: "draft-prompt",
                    rows: 4,
                    maxlength: MAX_PROMPT_CHARS,
                    disabled: preview_busy() || busy(),
                    value: "{prompt}",
                    oninput: move |event| prompt.set(event.value()),
                }
                button {
                    r#type: "button",
                    disabled: preview_busy() || busy() || self.approvals.is_blocked() || prompt().trim().is_empty(),
                    onclick: move |_| self.start_draft_preview(agent_id.clone()),
                    if preview_busy() { "Streaming draft preview…" } else { "Preview saved draft" }
                }
                if preview_busy() {
                    p { role: "status", "Receiving response from the stored draft…" }
                }
                if !draft_preview_output().is_empty() {
                    pre { id: "stored-agent-draft-preview-output", "aria-live": "polite", "{draft_preview_output}" }
                }
                if let Some(Ok(message)) = draft_preview_status.read().as_ref() {
                    p { role: "status", "{message}" }
                }
                if let Some(Err(message)) = draft_preview_status.read().as_ref() {
                    ErrorNotice { message: format!("Draft preview did not complete: {message}") }
                }
            }
        }
    }
    fn versions(self, agent_id: String) -> Element {
        let Self {
            mut catalog,
            selected,
            versions_state,
            mut busy,
            mut notice,
            preview_busy,
            ..
        } = self;
        rsx! {
            h3 { "Versions" }
            match versions_state.read().as_ref() {
                None => rsx! { p { role: "status", "Loading versions…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load versions: {error}") } },
                Some(Ok(items)) if items.is_empty() => rsx! { p { "No versions found for this agent." } },
                Some(Ok(items)) => rsx! {
                    ul { class: "factory-picker-list",
                        for version in items.iter().take(VERSION_PAGE_SIZE as usize) {
                            li { key: "{version.id}", "data-version-id": "{version.id}",
                                span {
                                    "Version {version.version_number.map_or_else(|| version.id.clone(), |number| number.to_string())}"
                                    if let Some(message) = &version.change_message { " · {message}" }
                                    if let Some(created) = &version.created_at { " · {created}" }
                                }
                                if let Some(Ok(agents)) = &*catalog.read()
                                    && agents.iter().find(|agent| agent.id == agent_id).and_then(|agent| agent.active_version_id.as_deref()) == Some(version.id.as_str()) {
                                    strong { " Active" }
                                } else {
                                    button {
                                        r#type: "button",
                                        disabled: busy() || preview_busy(),
                                        onclick: {
                                            let agent_id = agent_id.clone();
                                            let version_id = version.id.clone();
                                            move |_| {
                                                if busy() || preview_busy() { return; }
                                                busy.set(true);
                                                notice.set(None);
                                                let agent_id = agent_id.clone();
                                                let version_id = version_id.clone();
                                                spawn(async move {
                                                    let result = activate(&agent_id, &version_id).await;
                                                    if selected.read().as_deref() == Some(agent_id.as_str()) {
                                                        match result {
                                                            Ok(()) => {
                                                                catalog.restart();
                                                                notice.set(Some(Ok(format!("Version {version_id} is active (confirmed by readback)."))));
                                                            }
                                                            Err(error) => notice.set(Some(Err(error))),
                                                        }
                                                    }
                                                    busy.set(false);
                                                });
                                            }
                                        },
                                        if busy() { "Activating…" } else { "Make active" }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}
fn use_agent_panel() -> AgentPanel {
    let catalog = use_resource(agents);
    let mut selected = use_signal(Selection::default);
    let mut versions_state = use_signal(|| None::<Result<Vec<Version>, String>>);
    let busy = use_signal(|| false);
    let notice = use_signal(|| None::<Result<String, String>>);
    use_effect(move || {
        let Some(agent_id) = remembered_preview_agent() else { return; };
        let available = catalog.read().as_ref().is_some_and(|result| {
            result.as_ref().is_ok_and(|agents| agents.iter().any(|agent| agent.id == agent_id))
        });
        if !available || selected.peek().as_deref().is_some() { return; }
        selected.write().select(agent_id.clone());
        spawn(async move {
            let result = load_versions(&agent_id).await.map_err(|error| error.to_string());
            if selected.peek().as_deref() == Some(agent_id.as_str()) { versions_state.set(Some(result)); }
        });
    });
    let versions_request = use_signal(|| 0_u64);
    let editor_open = use_signal(|| false);
    let editor_state = use_signal(|| None::<Result<AgentConfig, String>>);
    let instructions = use_signal(String::new);
    let model = use_signal(String::new);
    let editor_error = use_signal(|| None::<String>);
    let prompt = use_signal(String::new);
    let preview_output = use_signal(String::new);
    let preview_status = use_signal(|| None::<Result<String, String>>);
    let draft_preview_output = use_signal(String::new);
    let draft_preview_status = use_signal(|| None::<Result<String, String>>);
    let preview_busy = use_signal(|| false);
    AgentPanel {
        catalog,
        selected,
        versions_state,
        busy,
        notice,
        versions_request,
        editor_open,
        editor_state,
        instructions,
        model,
        editor_error,
        prompt,
        preview_output,
        preview_status,
        draft_preview_output,
        draft_preview_status,
        preview_busy,
        approvals: use_approval_queue(),
        draft_active: use_signal(|| false),
    }
}
#[component]
pub(super) fn StoredAgents() -> Element {
    let panel = use_agent_panel();
    let AgentPanel {
        mut catalog,
        mut selected,
        mut versions_state,
        busy,
        mut notice,
        mut editor_open,
        mut editor_state,
        mut editor_error,
        preview_busy,
        ..
    } = panel;
    let on_change = use_callback(move |change: Change| {
        let update = selected.write().apply(change);
        if update.refresh {
            catalog.restart();
        }
        if update.cleared {
            remember_preview_agent(None);
            versions_state.set(None);
            editor_open.set(false);
            editor_state.set(None);
            editor_error.set(None);
        }
        notice.set(Some(update.notice));
    });

    rsx! {
        main { class: "workflow-history", "data-testid": "stored-agents",
            Link { to: Route::Home {}, "Back to Scarlett" }
            h1 { "Stored agents" }
            p { "Choose a published stored agent to review versions, edit a durable draft, or preview its published version." }
            CreateAgent { on_change: move |change| on_change.call(change) }
            {panel.picker()}
            DeleteAgent { selection: selected, blocked: busy() || preview_busy() || panel.approvals.is_blocked(), on_change: move |change| on_change.call(change) }
            if let Some(agent_id) = selected.read().as_deref().map(str::to_owned) {
                h2 { "Stored agent: {agent_id}" }
                {panel.settings(agent_id.clone())}
                {panel.published_preview(agent_id.clone())}
                {panel.draft_preview(agent_id.clone())}
                AgentApprovals {
                    key: "{agent_id}",
                    scope: ApprovalScope { agent: agent_id.clone(), project: None, thread: None },
                    agent_name: catalog.read().as_ref().and_then(|result| result.as_ref().ok())
                        .and_then(|agents| agents.iter().find(|agent| agent.id == agent_id))
                        .and_then(|agent| agent.name.clone()).map_or_else(|| agent_id.clone(), |name| name),
                    queue: panel.approvals, run_busy: preview_busy(),
                    on_reply: move |(text, finished): (String, bool)| panel.resume_preview(text, finished),
                }
                {panel.versions(agent_id.clone())}
            }
            if let Some(Ok(text)) = notice.read().as_ref() {
                p { role: "status", "{text}" }
            }
            if let Some(Err(text)) = notice.read().as_ref() {
                ErrorNotice { message: text.clone() }
            }
        }
    }
}


#[cfg(test)]
mod tests;
