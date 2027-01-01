use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{AGENTS, MAX_INSTRUCTIONS_CHARS, MAX_MODEL_CHARS, validate_editor};
use crate::{api, shell::ErrorNotice};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    id: String,
    generation: u64,
}

#[derive(Default)]
pub(super) struct Selection {
    current: Option<Target>,
    prompt: Option<Target>,
    generation: u64,
}

impl Selection {
    pub(super) fn as_deref(&self) -> Option<&str> {
        self.current.as_ref().map(|target| target.id.as_str())
    }

    pub(super) fn select(&mut self, id: String) {
        self.generation = self.generation.wrapping_add(1);
        self.current = Some(Target {
            id,
            generation: self.generation,
        });
        self.prompt = None;
    }

    fn confirm(&mut self) {
        self.prompt = self.current.clone();
    }

    fn dismiss(&mut self) {
        self.prompt = None;
    }

    fn take_prompt(&mut self) -> Option<Target> {
        self.prompt
            .take()
            .filter(|target| Some(target) == self.current.as_ref())
    }

    pub(super) fn apply(&mut self, change: Change) -> Update {
        match change {
            Change::Created(id) => Update {
                refresh: true,
                cleared: false,
                notice: Ok(format!("Stored agent {id} created and confirmed.")),
            },
            Change::Deleted(target, result) => {
                let refresh = result.is_ok();
                let confirmed = matches!(result, Ok(Readback::Absent));
                let cleared = confirmed && self.current.as_ref() == Some(&target);
                if cleared {
                    self.current = None;
                    self.dismiss();
                }
                let notice = match result {
                    Ok(Readback::Absent) => Ok(format!(
                        "Stored agent {} deleted and confirmed absent.",
                        target.id
                    )),
                    Ok(Readback::Unverified(message)) | Err(message) => Err(message),
                };
                Update {
                    refresh,
                    cleared,
                    notice,
                }
            }
        }
    }
}

pub(super) enum Change {
    Created(String),
    Deleted(Target, Result<Readback, String>),
}

pub(super) struct Update {
    pub(super) refresh: bool,
    pub(super) cleared: bool,
    pub(super) notice: Result<String, String>,
}

pub(super) enum Readback {
    Absent,
    Unverified(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedAgent {
    id: String,
    status: Option<String>,
    active_version_id: Option<String>,
}

fn create_body(id: &str, name: &str, instructions: &str, model: &str) -> Value {
    let mut body = json!({
        "name": name,
        "instructions": instructions,
        "model": {"provider": "openai", "name": model},
        "autoPublish": true,
    });
    if !id.is_empty() {
        body["id"] = Value::String(id.to_owned());
    }
    body
}

fn published_id(response: CreatedAgent, requested: &str) -> Result<String, String> {
    if response.id.is_empty()
        || (!requested.is_empty() && response.id != requested)
        || response.status.as_deref() != Some("published")
        || response
            .active_version_id
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err("The server did not confirm creation of a published stored agent.".into());
    }
    Ok(response.id)
}

#[derive(Deserialize)]
struct DeleteResult {
    success: bool,
}

fn confirm_deletion(result: Result<Value, api::ApiError>) -> Readback {
    match result {
        Err(api::ApiError::Http { status: 404, .. }) => Readback::Absent,
        Ok(_) => Readback::Unverified(
            "Deletion was accepted, but the stored agent is still published.".into(),
        ),
        Err(error) => Readback::Unverified(format!(
            "Deletion was accepted, but readback failed: {error}"
        )),
    }
}

async fn delete_agent(agent_id: &str) -> Result<Readback, String> {
    let url = format!("{AGENTS}/{}", api::encode(agent_id));
    let result: DeleteResult = api::delete(&url).await.map_err(|error| error.to_string())?;
    if !result.success {
        return Err("The server did not confirm stored-agent deletion.".into());
    }
    Ok(confirm_deletion(
        api::get(&format!("{url}?status=published")).await,
    ))
}

#[component]
pub(super) fn CreateAgent(on_change: EventHandler<Change>) -> Element {
    let mut id = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut instructions = use_signal(String::new);
    let mut model = use_signal(String::new);
    let mut error = use_signal(|| None::<String>);
    let mut creating = use_signal(|| false);
    rsx! {
        section { class: "stored-agent-editor", aria_label: "Create stored agent", "data-testid": "stored-agent-create",
            h2 { "Create stored agent" }
            form { class: "factory-details-form",
                onsubmit: move |event| {
                    event.prevent_default();
                    if creating() { return; }
                    let model_id = model().trim().to_owned();
                    if let Err(message) = validate_editor(&instructions.peek(), &model_id) {
                        error.set(Some(message));
                        return;
                    }
                    let requested = id().trim().to_owned();
                    let body = create_body(&requested, &name.peek(), &instructions.peek(), &model_id);
                    creating.set(true);
                    error.set(None);
                    spawn(async move {
                        let result = api::post(AGENTS, &body).await.map_err(|error| error.to_string())
                            .and_then(|reply| published_id(reply, &requested));
                        match result {
                            Ok(created) => {
                                id.set(String::new());
                                name.set(String::new());
                                instructions.set(String::new());
                                model.set(String::new());
                                on_change.call(Change::Created(created));
                            }
                            Err(message) => error.set(Some(message)),
                        }
                        creating.set(false);
                    });
                },
                label { r#for: "stored-agent-create-id", "Agent ID (optional)" }
                input { id: "stored-agent-create-id", name: "id", r#type: "text", maxlength: 256, disabled: creating(), value: "{id}", oninput: move |event| id.set(event.value()) }
                p { "Leave the ID blank to derive it from the name." }
                label { r#for: "stored-agent-create-name", "Name" }
                input { id: "stored-agent-create-name", name: "name", r#type: "text", required: true, disabled: creating(), value: "{name}", oninput: move |event| name.set(event.value()) }
                label { r#for: "stored-agent-create-instructions", "Instructions" }
                textarea { id: "stored-agent-create-instructions", name: "instructions", rows: 5, maxlength: MAX_INSTRUCTIONS_CHARS, disabled: creating(), value: "{instructions}", oninput: move |event| instructions.set(event.value()) }
                label { r#for: "stored-agent-create-model", "OpenAI model ID" }
                input { id: "stored-agent-create-model", name: "model", r#type: "text", maxlength: MAX_MODEL_CHARS, required: true, disabled: creating(), value: "{model}", oninput: move |event| model.set(event.value()) }
                crate::ui::Button { primary: true, submit: true, test_id: "stored-agent-create-submit", disabled: creating(),
                    if creating() { "Creating…" } else { "Create stored agent" }
                }
                if let Some(message) = &*error.read() {
                    ErrorNotice { message: message.clone() }
                }
            }
        }
    }
}

#[component]
pub(super) fn DeleteAgent(
    mut selection: Signal<Selection>,
    blocked: bool,
    on_change: EventHandler<Change>,
) -> Element {
    let mut deleting = use_signal(|| false);
    let state = selection.read();
    rsx! {
        if let Some(id) = state.as_deref() {
            h2 { "Stored agent: {id}" }
            section { class: "stored-agent-editor factory-details-form", aria_label: "Stored agent actions",
                button {
                    r#type: "button", "data-testid": "stored-agent-delete", disabled: blocked || deleting(),
                    onclick: move |_| selection.write().confirm(),
                    if deleting() { "Deleting…" } else { "Delete stored agent" }
                }
                if let Some(target) = &state.prompt {
                    section { class: "factory-details-form", "data-testid": "stored-agent-delete-confirm", role: "alertdialog", aria_label: "Confirm stored-agent deletion",
                        h3 { "Delete {target.id}?" }
                        p { "This permanently deletes this stored agent and its versions." }
                        div { class: "create-board-actions",
                            button { r#type: "button", "data-testid": "stored-agent-delete-cancel", onclick: move |_| selection.write().dismiss(), "Cancel" }
                            button {
                                r#type: "button", "data-testid": "stored-agent-delete-submit", disabled: blocked || deleting(),
                                onclick: move |_| {
                                    if blocked || deleting() { return; }
                                    let Some(target) = selection.write().take_prompt() else { return; };
                                    deleting.set(true);
                                    spawn(async move {
                                        let result = delete_agent(&target.id).await;
                                        on_change.call(Change::Deleted(target, result));
                                        deleting.set(false);
                                    });
                                },
                                "Confirm delete"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_agent_id_is_derived_by_the_server_and_uses_the_returned_id() {
        let body = create_body("", "  Support   Agent  ", "Answer questions", "gpt-4o-mini");
        assert!(body.get("id").is_none());
        assert_eq!(body["name"], "  Support   Agent  ");
        let response = serde_json::from_value(
            json!({"id":"support-agent","status":"published","activeVersionId":"v1"}),
        )
        .unwrap();
        assert_eq!(published_id(response, "").unwrap(), "support-agent");
    }

    #[test]
    fn changing_selection_closes_the_prompt_and_late_delete_cannot_clear_it() {
        let mut selection = Selection::default();
        selection.select("A".into());
        selection.confirm();
        selection.select("B".into());
        assert!(selection.take_prompt().is_none());
        selection.select("A".into());
        selection.confirm();
        let target = selection.take_prompt().unwrap();
        selection.select("B".into());
        selection.select("A".into());
        selection.confirm();
        let update = selection.apply(Change::Deleted(target, Ok(Readback::Absent)));
        assert!(update.refresh);
        assert!(!update.cleared);
        assert_eq!(selection.as_deref(), Some("A"));
        assert_eq!(selection.take_prompt().unwrap().id, "A");
    }

    #[test]
    fn creating_refreshes_the_catalog_without_resetting_the_active_editor() {
        let mut selection = Selection::default();
        selection.select("editing-agent".into());
        selection.confirm();
        let update = selection.apply(Change::Created("new-agent".into()));
        assert!(update.refresh);
        assert!(!update.cleared);
        assert_eq!(selection.as_deref(), Some("editing-agent"));
        assert_eq!(selection.take_prompt().unwrap().id, "editing-agent");
    }

    #[test]
    fn accepted_delete_with_failed_readback_refreshes_without_claiming_success() {
        let mut selection = Selection::default();
        selection.select("A".into());
        selection.confirm();
        let target = selection.take_prompt().unwrap();
        let readback = confirm_deletion(Err(api::ApiError::Http {
            status: 503,
            message: None,
        }));
        let update = selection.apply(Change::Deleted(target, Ok(readback)));
        assert!(update.refresh);
        assert!(!update.cleared);
        assert_eq!(selection.as_deref(), Some("A"));
        assert_eq!(
            update.notice.unwrap_err(),
            "Deletion was accepted, but readback failed: Factory returned HTTP 503"
        );
        selection.confirm();
        let target = selection.take_prompt().unwrap();
        let update = selection.apply(Change::Deleted(target, Ok(Readback::Absent)));
        assert!(update.cleared);
        assert!(selection.as_deref().is_none());
    }
}
