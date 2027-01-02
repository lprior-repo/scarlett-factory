mod mutations;

use dioxus::prelude::*;
use gloo_net::http::Request;
use js_sys::{Reflect, Uint8Array};
use serde::Deserialize;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{ReadableStreamDefaultReader, TextDecodeOptions, TextDecoder};

use crate::{ErrorNotice, Route, api};
use mutations::{Change, CreateAgent, DeleteAgent, Selection};

const AGENTS: &str = "/api/stored/agents";
const AGENT_PAGE_SIZE: u32 = 100;
const VERSION_PAGE_SIZE: u32 = 20;
const MAX_INSTRUCTIONS_CHARS: usize = 32_000;
const MAX_MODEL_CHARS: usize = 256;
const MAX_PROMPT_CHARS: usize = 8_192;
const MAX_STREAM_BYTES: usize = 1_048_576;
const MAX_REPLY_CHARS: usize = 262_144;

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
    on_text: impl FnMut(&str),
) -> Result<(), String> {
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
    let response = Request::post(&url)
        .header("accept", "text/event-stream")
        .json(&body)
        .map_err(|error| error.to_string())?
        .send()
        .await
        .map_err(|error| format!("Could not start the stored-agent preview: {error}"))?;
    if !response.ok() {
        let status = response.status();
        #[derive(Deserialize)]
        struct PreviewFailure {
            error: Option<String>,
            message: Option<String>,
        }
        let message = response
            .json::<PreviewFailure>()
            .await
            .ok()
            .and_then(|body| body.error.or(body.message));
        return Err(
            message.unwrap_or_else(|| format!("Stored-agent preview returned HTTP {status}."))
        );
    }
    if !response
        .headers()
        .get("content-type")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .starts_with("text/event-stream")
    {
        return Err("Stored-agent preview returned an unexpected response type.".into());
    }
    let body = response
        .body()
        .ok_or_else(|| "Stored-agent preview returned no stream body.".to_owned())?;
    let reader = ReadableStreamDefaultReader::new(&body)
        .map_err(|_| "Could not read the stored-agent preview stream.".to_owned())?;
    read_preview(reader, on_text).await
}

const MAX_EVENT_BYTES: usize = 64 * 1024;

fn drain_frames(
    pending: &mut String,
    mut accept: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut consumed = 0;
    while let Some((length, delimiter_len)) = next_sse_frame(&pending[consumed..]) {
        if length > MAX_EVENT_BYTES {
            return Err("Stored-agent preview contained an oversized event.".into());
        }
        let frame_end = consumed.saturating_add(length);
        accept(&pending[consumed..frame_end])?;
        consumed = frame_end.saturating_add(delimiter_len);
    }
    pending.drain(..consumed);
    if pending.len() > MAX_EVENT_BYTES {
        return Err("Stored-agent preview contained an oversized event.".into());
    }
    Ok(())
}

async fn read_preview(
    reader: ReadableStreamDefaultReader,
    mut on_text: impl FnMut(&str),
) -> Result<(), String> {
    let decoder = TextDecoder::new()
        .map_err(|_| "Could not decode the stored-agent preview stream.".to_owned())?;
    let options = TextDecodeOptions::new();
    options.set_stream(true);
    let done_key = JsValue::from_str("done");
    let value_key = JsValue::from_str("value");
    let invalid_chunk = || "Stored-agent preview returned an invalid stream chunk.".to_owned();
    let mut pending = String::new();
    let mut bytes_read = 0usize;
    let mut reply_chars = 0usize;
    let mut saw_finish = false;
    let mut saw_failure = false;
    let mut saw_done = false;

    const MAX_STREAM_CHUNKS: usize = 16_384;
    for index in 0..=MAX_STREAM_CHUNKS {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| "Stored-agent preview stream ended unexpectedly.".to_owned())?;
        let done = Reflect::get(&result, &done_key)
            .map_err(|_| invalid_chunk())?
            .as_bool()
            .ok_or_else(invalid_chunk)?;
        if done {
            pending.push_str(
                &decoder
                    .decode()
                    .map_err(|_| "Could not decode the final preview stream chunk.".to_owned())?,
            );
            if pending.len() > MAX_EVENT_BYTES {
                return Err("Stored-agent preview contained an oversized event.".into());
            }
            if !pending.is_empty() {
                accept_sse_frame(
                    &pending,
                    &mut saw_finish,
                    &mut saw_failure,
                    &mut saw_done,
                    &mut reply_chars,
                    &mut on_text,
                )?;
            }
            break;
        }
        if index == MAX_STREAM_CHUNKS {
            return Err("Stored-agent preview exceeded the chunk limit.".into());
        }
        let chunk: Uint8Array = Reflect::get(&result, &value_key)
            .map_err(|_| invalid_chunk())?
            .dyn_into()
            .map_err(|_| invalid_chunk())?;
        bytes_read = bytes_read.saturating_add(chunk.length() as usize);
        if bytes_read > MAX_STREAM_BYTES {
            return Err("Stored-agent preview exceeded the response size limit.".into());
        }
        pending.push_str(
            &decoder
                .decode_with_js_u8_array_and_options(&chunk, &options)
                .map_err(|_| "Could not decode the stored-agent preview stream.".to_owned())?,
        );
        drain_frames(&mut pending, |frame| {
            accept_sse_frame(
                frame,
                &mut saw_finish,
                &mut saw_failure,
                &mut saw_done,
                &mut reply_chars,
                &mut on_text,
            )
        })?;
    }
    if successful_terminal(saw_finish, saw_failure, saw_done) {
        Ok(())
    } else {
        Err("Stored-agent preview ended without a successful terminal event.".into())
    }
}

fn successful_terminal(saw_finish: bool, saw_failure: bool, saw_done: bool) -> bool {
    saw_finish && !saw_failure && saw_done
}

fn next_sse_frame(pending: &str) -> Option<(usize, usize)> {
    let lf = pending.find("\n\n").map(|index| (index, 2));
    let crlf = pending.find("\r\n\r\n").map(|index| (index, 4));
    match (lf, crlf) {
        (Some(left), Some(right)) if left.0 <= right.0 => Some(left),
        (Some(_), Some(right)) => Some(right),
        (Some(frame), None) | (None, Some(frame)) => Some(frame),
        (None, None) => None,
    }
}

fn accept_sse_frame(
    frame: &str,
    saw_finish: &mut bool,
    saw_failure: &mut bool,
    saw_done: &mut bool,
    reply_chars: &mut usize,
    on_text: &mut impl FnMut(&str),
) -> Result<(), String> {
    if frame.len() > MAX_EVENT_BYTES {
        return Err("Stored-agent preview contained an oversized event.".into());
    }
    let data = frame
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    if data.is_empty() {
        return Ok(());
    }
    if data == "[DONE]" {
        *saw_done = true;
        return Ok(());
    }
    let event: serde_json::Value = serde_json::from_str(&data)
        .map_err(|_| "Stored-agent preview returned malformed stream data.".to_owned())?;
    match event.get("type").and_then(serde_json::Value::as_str) {
        Some("text-delta") => {
            let text = event
                .pointer("/payload/text")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "Stored-agent preview returned an invalid text event.".to_owned())?;
            *reply_chars = reply_chars.saturating_add(text.chars().count());
            if *reply_chars > MAX_REPLY_CHARS {
                return Err("Stored-agent preview exceeded the reply size limit.".into());
            }
            on_text(text);
        }
        Some("error") => {
            let message = event
                .pointer("/payload/error/message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Stored-agent preview failed.");
            return Err(message.to_owned());
        }
        Some("finish") => {
            *saw_finish = true;
            let steps = event
                .pointer("/payload/output/steps")
                .and_then(serde_json::Value::as_array);
            *saw_failure |= event
                .pointer("/payload/finishReason")
                .and_then(serde_json::Value::as_str)
                == Some("suspended")
                || matches!(
                    event
                        .pointer("/payload/stepResult/reason")
                        .and_then(serde_json::Value::as_str),
                    Some("error" | "abort")
                )
                || steps.is_some_and(|steps| {
                    steps.iter().any(|step| {
                        matches!(
                            step.get("finishReason").and_then(serde_json::Value::as_str),
                            Some("suspended" | "error" | "abort")
                        ) || step
                            .pointer("/stepResult/reason")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|reason| matches!(reason, "error" | "abort"))
                    })
                });
        }
        _ => {}
    }
    Ok(())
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
}
impl AgentPanel {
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
                                disabled: busy() || preview_busy(),
                                aria_pressed: selected.read().as_deref() == Some(agent.id.as_str()),
                                onclick: {
                                    let id = agent.id.clone();
                                    move |_| {
                                        if busy() || preview_busy() { return; }
                                        let request = versions_request() + 1;
                                        versions_request.set(request);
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
                    disabled: preview_busy() || busy() || prompt().trim().is_empty(),
                    onclick: {
                        let agent_id = agent_id.clone();
                        move |_| {
                            if preview_busy() || busy() { return; }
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
                                    preview_status.set(Some(result.map(|()| "Preview completed.".to_owned())));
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

        if preview_busy() || busy() {
            return;
        }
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
                draft_preview_status
                    .set(Some(result.map(|()| "Draft preview completed.".to_owned())));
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
                    disabled: preview_busy() || busy() || prompt().trim().is_empty(),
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
    let selected = use_signal(Selection::default);
    let versions_state = use_signal(|| None::<Result<Vec<Version>, String>>);
    let busy = use_signal(|| false);
    let notice = use_signal(|| None::<Result<String, String>>);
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
            DeleteAgent { selection: selected, blocked: busy() || preview_busy(), on_change: move |change| on_change.call(change) }
            if let Some(agent_id) = selected.read().as_deref().map(str::to_owned) {
                h2 { "Stored agent: {agent_id}" }
                {panel.settings(agent_id.clone())}
                {panel.published_preview(agent_id.clone())}
                {panel.draft_preview(agent_id.clone())}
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

#[test]
fn preview_drains_complete_frames_once_and_bounds_completed_events() -> Result<(), String> {
    let mut text = String::from("one\n\ntwo\r\n\r\npartial");
    let mut received = Vec::new();
    drain_frames(&mut text, |frame| {
        received.push(frame.to_owned());
        Ok(())
    })?;
    assert_eq!(received, ["one", "two"]);
    assert_eq!(text, "partial");
    let mut large = format!("{}\n\n", "x".repeat(MAX_EVENT_BYTES + 1));
    assert!(drain_frames(&mut large, |_| Ok(())).is_err());
    Ok(())
}
#[cfg(test)]
mod tests;
