//! Create a custom board: its key, name, optional description and one or more resting or
//! terminal phases, each entered by the user. Nothing is created or run until the form is
//! submitted; Factory validates the board and its refusals are shown as written.
//!
//! Contract: `node_modules/@mastra/factory/dist/routes/{contracts,boards}.js`,
//! `packages/_internals/factory-contract/dist/index.js` and `boards/board-writes.js`.
//! The write is `POST /web/factory/projects/:id/boards` with `storedBoardInputSchema`.
//! Access is gated on `canEdit` from `GET /web/factory/projects/:id/boards/work`.

use dioxus::prelude::*;
use gloo_net::http::Request;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use crate::{ErrorNotice, Route, api, board_route, form_text};

const PROJECTS: &str = "/web/factory/projects";
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

// ---- Wire shapes ----

/// The `canEdit` flag of the Work board detail, which is the caller's organization-admin gate.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkResponse {
    can_edit: bool,
}

#[derive(Serialize)]
struct CreateBody {
    key: String,
    name: String,
    description: Option<String>,
    phases: Vec<PhaseInput>,
}

/// One phase as the user entered it. `nextPhases` is left out so Factory derives it:
/// a resting phase moves to every other phase, a terminal phase moves nowhere.
#[derive(Serialize)]
struct PhaseInput {
    key: String,
    name: String,
    description: Option<String>,
    kind: Kind,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Resting,
    Terminal,
}

#[derive(Deserialize)]
struct CreatedResponse {
    board: CreatedBoard,
}

#[derive(Deserialize)]
struct CreatedBoard {
    key: String,
}

/// Factory's refusal body: `{ error, message? }`.
#[derive(Deserialize)]
struct Failure {
    error: Option<String>,
    message: Option<String>,
}

// ---- Transport ----

fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

async fn load_can_edit(project: String) -> Result<bool, api::ApiError> {
    let url = format!("{PROJECTS}/{}/boards/work", encode(&project));
    Ok(api::get::<WorkResponse>(&url).await?.can_edit)
}

/// Sends the create. On 201 returns the new board's key; any refusal keeps Factory's message.
async fn create_board(project: &str, body: &CreateBody) -> Result<String, String> {
    let url = format!("{PROJECTS}/{}/boards", encode(project));
    let request = Request::post(&url)
        .header("accept", "application/json")
        .json(body)
        .map_err(|error| refused(error.to_string()))?;
    let response = request
        .send()
        .await
        .map_err(|error| refused(error.to_string()))?;
    if response.ok() {
        let created: CreatedResponse = response
            .json()
            .await
            .map_err(|error| refused(error.to_string()))?;
        return Ok(created.board.key);
    }
    let status = response.status();
    let message = match response.json::<Failure>().await.ok() {
        Some(failure) => failure.message.or(failure.error),
        None => None,
    };
    Err(refused(message.unwrap_or_else(|| format!("HTTP {status}"))))
}

fn refused(reason: String) -> String {
    format!("The board was not created. {reason}")
}

// ---- Form reading ----

fn field(event: &FormEvent, name: &str) -> String {
    form_text(event, name).unwrap_or_default().trim().to_owned()
}

/// Blank text is no description at all, so it is sent as `null`.
fn optional(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// Reads the whole form. Only presence is checked here; identifiers, duplicate keys and
/// every other rule are Factory's and come back as its refusal message.
fn read_board(event: &FormEvent, rows: &[u64]) -> Result<CreateBody, String> {
    let key = field(event, "key");
    if key.is_empty() {
        return Err("Give the board a key.".into());
    }
    let name = field(event, "name");
    if name.is_empty() {
        return Err("Name the board.".into());
    }
    let phases = rows
        .iter()
        .enumerate()
        .map(|(index, row)| read_phase(event, *row, index + 1))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CreateBody {
        key,
        name,
        description: optional(field(event, "description")),
        phases,
    })
}

fn read_phase(event: &FormEvent, row: u64, number: usize) -> Result<PhaseInput, String> {
    let key = field(event, &format!("phase-{row}-key"));
    if key.is_empty() {
        return Err(format!("Give phase {number} a key."));
    }
    let name = field(event, &format!("phase-{row}-name"));
    if name.is_empty() {
        return Err(format!("Name phase {number}."));
    }
    let kind = match form_text(event, &format!("phase-{row}-kind")).as_deref() {
        Some("terminal") => Kind::Terminal,
        _ => Kind::Resting,
    };
    Ok(PhaseInput {
        key,
        name,
        description: optional(field(event, &format!("phase-{row}-description"))),
        kind,
    })
}

// ---- Components ----

#[component]
pub(super) fn CreateBoardScreen(project_id: String) -> Element {
    let gate = use_resource(use_reactive!(|project_id| load_can_edit(project_id)));
    match &*gate.read() {
        Some(Ok(true)) => rsx! { CreateBoardForm { project_id } },
        Some(Ok(false)) => rsx! {
            main { class: "create-board", "data-testid": "create-board-page",
                h1 { "New board" }
                p { class: "muted", role: "status",
                    "Only organization admins can create boards in this project." }
                Link { to: Route::FactoryHome { project_id: project_id.clone() }, "Back to factory" }
            }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading board…" } },
    }
}

/// The form, with one row per phase. Rows are keyed by a stable id so inputs keep their
/// values when another row is added or removed.
#[component]
fn CreateBoardForm(project_id: String) -> Element {
    let navigator = use_navigator();
    let mut busy = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let mut next_row = use_signal(|| 1_u64);
    let mut rows = use_signal(|| vec![0_u64]);

    let submit = {
        let project_id = project_id.clone();
        move |event: FormEvent| {
            event.prevent_default();
            if busy() {
                return;
            }
            let body = match read_board(&event, &rows()) {
                Ok(body) => body,
                Err(message) => {
                    notice.set(Some(message));
                    return;
                }
            };
            busy.set(true);
            notice.set(None);
            let project_id = project_id.clone();
            spawn(async move {
                let outcome = create_board(&project_id, &body).await;
                busy.set(false);
                match outcome {
                    Ok(key) => {
                        navigator.push(board_route(&project_id, &key, None));
                    }
                    Err(message) => notice.set(Some(message)),
                }
            });
        }
    };

    let current = rows();
    let removable = current.len() > 1;
    rsx! {
        main { class: "create-board", "data-testid": "create-board-page",
            header { class: "create-board-header",
                h1 { "New board" }
                Link { to: Route::FactoryHome { project_id: project_id.clone() }, "Back to factory" }
            }
            if let Some(message) = notice() {
                ErrorNotice { message }
            }
            form { class: "create-board-form", "data-testid": "create-board-form", onsubmit: submit,
                label { r#for: "board-key", "Key" }
                input { id: "board-key", name: "key", r#type: "text", required: true,
                    disabled: busy() }
                label { r#for: "board-name", "Board name" }
                input { id: "board-name", name: "name", r#type: "text", required: true,
                    disabled: busy() }
                label { r#for: "board-description", "Description" }
                input { id: "board-description", name: "description", r#type: "text",
                    placeholder: "Add a description", disabled: busy() }
                h2 { "Phases" }
                ol { class: "create-board-phases", "data-testid": "create-board-phases",
                    for (number, row) in current.iter().copied().enumerate().map(|(index, row)| (index + 1, row)) {
                        li { key: "{row}", "data-phase-row": "{row}",
                            h3 { "Phase {number}" }
                            label { r#for: "phase-{row}-key", "Phase key" }
                            input { id: "phase-{row}-key", name: "phase-{row}-key", r#type: "text",
                                required: true, disabled: busy() }
                            label { r#for: "phase-{row}-name", "Phase name" }
                            input { id: "phase-{row}-name", name: "phase-{row}-name", r#type: "text",
                                required: true, disabled: busy() }
                            label { r#for: "phase-{row}-description", "Phase description" }
                            input { id: "phase-{row}-description", name: "phase-{row}-description",
                                r#type: "text", placeholder: "Add a description", disabled: busy() }
                            label { r#for: "phase-{row}-kind", "Phase kind" }
                            select { id: "phase-{row}-kind", name: "phase-{row}-kind", disabled: busy(),
                                option { value: "resting", "Resting" }
                                option { value: "terminal", "Terminal" }
                            }
                            button { r#type: "button", disabled: busy() || !removable,
                                onclick: move |_| rows.write().retain(|id| *id != row),
                                "Remove phase {number}" }
                        }
                    }
                }
                button { r#type: "button", disabled: busy(),
                    onclick: move |_| {
                        let row = next_row();
                        next_row.set(row + 1);
                        rows.write().push(row);
                    },
                    "Add phase" }
                div { class: "create-board-actions",
                    Link { to: Route::FactoryHome { project_id: project_id.clone() }, "Cancel" }
                    button { r#type: "submit", "data-testid": "create-board-submit", disabled: busy(),
                        "Create board" }
                }
            }
        }
    }
}
