use crate::api::board_path;
use dioxus::prelude::*;
use gloo_net::http::{Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    api::{self, ApiError},
    routes::Route,
    shell::ErrorNotice,
};

const REVISION_MISMATCH: &str = "revision_mismatch";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct BoardResponse {
    board: StoredBoard,
    #[serde(default)]
    can_edit: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct StoredBoard {
    key: String,
    name: String,
    description: Option<String>,
    phases: Vec<Phase>,
    revision: Option<i64>,
    source: Source,
    #[serde(default)]
    problems: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Source {
    Builtin,
    App,
    Stored,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Phase {
    key: String,
    name: String,
    kind: PhaseKind,
    #[serde(default)]
    description: Option<String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardPatch {
    name: String,
    description: Option<String>,
    phases: Vec<Phase>,
    expected_revision: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResetBody {
    expected_revision: i64,
}

#[derive(Deserialize)]
struct Failure {
    error: Option<String>,
    message: Option<String>,
}

enum SaveError {
    Stale,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Notice {
    Text(String),
    Stale,
}

impl SaveError {
    fn notice(self, verb: &str) -> Notice {
        match self {
            Self::Stale => Notice::Stale,
            Self::Failed(message) => Notice::Text(format!("The board was not {verb}. {message}")),
        }
    }
}

fn transport(error: gloo_net::Error) -> SaveError {
    SaveError::Failed(error.to_string())
}

async fn checked(request: Result<Request, gloo_net::Error>) -> Result<Response, SaveError> {
    let response = request
        .map_err(transport)?
        .send()
        .await
        .map_err(transport)?;
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    match response.json::<Failure>().await.ok() {
        Some(failure) if failure.error.as_deref() == Some(REVISION_MISMATCH) => {
            Err(SaveError::Stale)
        }
        Some(failure) => Err(SaveError::Failed(
            failure
                .message
                .or(failure.error)
                .unwrap_or_else(|| format!("HTTP {status}")),
        )),
        None => Err(SaveError::Failed(format!("HTTP {status}"))),
    }
}

async fn send(request: Result<Request, gloo_net::Error>) -> Result<BoardResponse, SaveError> {
    checked(request).await?.json().await.map_err(transport)
}

async fn load_board(project: String, board: String) -> Result<BoardResponse, ApiError> {
    api::get(&board_path(&project, &board)).await
}

async fn save_board(
    project: &str,
    board: &str,
    body: &BoardPatch,
) -> Result<BoardResponse, SaveError> {
    let request = Request::patch(&board_path(project, board))
        .header("accept", "application/json")
        .json(body);
    send(request).await
}

async fn reset_board(
    project: &str,
    board: &str,
    expected_revision: i64,
) -> Result<BoardResponse, SaveError> {
    let body = ResetBody { expected_revision };
    let request = Request::post(&format!("{}/reset", board_path(project, board)))
        .header("accept", "application/json")
        .json(&body);
    send(request).await
}

async fn delete_board(project: &str, board: &str, expected_revision: i64) -> Result<(), SaveError> {
    let url = format!(
        "{}?expectedRevision={expected_revision}",
        board_path(project, board)
    );
    let request = Request::delete(&url)
        .header("accept", "application/json")
        .build();
    checked(request).await.map(drop)
}

struct Edits {
    name: String,
    description: Option<String>,
    phases: Vec<Phase>,
}

fn field(event: &Event<FormData>, name: &str) -> String {
    match event.get_first(name) {
        Some(FormValue::Text(value)) => value,
        _ => String::new(),
    }
}

fn optional(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn read_edits(event: &Event<FormData>, base: &StoredBoard) -> Result<Edits, String> {
    let name = field(event, "name").trim().to_owned();
    if name.is_empty() {
        return Err("Name the board.".into());
    }
    let mut phases = base.phases.clone();
    for (index, phase) in phases.iter_mut().enumerate() {
        let phase_name = field(event, &format!("phase-{index}-name"))
            .trim()
            .to_owned();
        if phase_name.is_empty() {
            return Err(format!("Name the \"{}\" phase.", phase.key));
        }
        phase.name = phase_name;
        phase.description = optional(&field(event, &format!("phase-{index}-description")));
    }
    Ok(Edits {
        name,
        description: optional(&field(event, "description")),
        phases,
    })
}

fn source_label(source: Source) -> &'static str {
    match source {
        Source::Builtin => "Factory default",
        Source::App => "Defined by the app",
        Source::Stored => "Saved in this project",
    }
}

fn kind_label(kind: PhaseKind) -> &'static str {
    match kind {
        PhaseKind::Resting => "Resting",
        PhaseKind::Working => "Working",
        PhaseKind::Terminal => "Terminal",
    }
}

fn phase_class(phase: &Phase, selected: Option<&str>) -> &'static str {
    if selected == Some(phase.key.as_str()) {
        "board-phase selected"
    } else {
        "board-phase"
    }
}

#[component]
pub(super) fn BoardSettingsPage(
    project_id: String,
    board_id: String,
    phase_key: Option<String>,
) -> Element {
    let mut loaded = use_resource(use_reactive!(|project_id, board_id| load_board(
        project_id, board_id
    )));
    let mut shell = use_context::<crate::shell::FactoryShellData>();
    let refresh = EventHandler::new(move |()| {
        loaded.restart();
        shell.restart();
    });
    if loaded.state()() == UseResourceState::Pending {
        return rsx! { p { role: "status", "Loading board…" } };
    }
    match &*loaded.read() {
        Some(Ok(response)) => {
            let version = format!(
                "{}/{}/{:?}",
                project_id, board_id, response.board.revision
            );
            rsx! {
                for key in [version] {
                    BoardForm {
                        key: "{key}",
                        project_id: project_id.clone(),
                        board: response.board.clone(),
                        can_edit: response.can_edit,
                        phase_key: phase_key.clone(),
                        refresh,
                    }
                }
            }
        }
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading board…" } },
    }
}

#[component]
fn BoardForm(
    project_id: String,
    board: StoredBoard,
    can_edit: bool,
    phase_key: Option<String>,
    refresh: EventHandler<()>,
) -> Element {
    let mut busy = use_signal(|| false);
    let mut notice = use_signal(|| None::<Notice>);
    let mut confirming = use_signal(|| false);
    let mut confirming_delete = use_signal(|| false);
    let navigator = use_navigator();

    let revision = board.revision;
    let writable = can_edit && revision.is_some();
    let can_reset = writable && board.source != Source::Stored;
    let deletable = writable && board.source == Source::Stored && board.key != "work";
    let name = board.name.clone();
    let description = board.description.clone().unwrap_or_default();
    let source = source_label(board.source);
    let selected = phase_key.clone();
    let missing = phase_key
        .as_deref()
        .filter(|key| !board.phases.iter().any(|phase| phase.key == *key))
        .map(str::to_owned);
    let current = notice();

    let save = {
        let (project, key, base) = (project_id.clone(), board.key.clone(), board.clone());
        move |event: Event<FormData>| {
            event.prevent_default();
            let Some(expected_revision) = revision.filter(|_| writable) else {
                return;
            };
            if busy() {
                return;
            }
            let edits = match read_edits(&event, &base) {
                Ok(edits) => edits,
                Err(message) => {
                    notice.set(Some(Notice::Text(message)));
                    return;
                }
            };
            if edits.name == base.name
                && edits.description == base.description
                && edits.phases == base.phases
            {
                notice.set(Some(Notice::Text("No changes to save.".into())));
                return;
            }
            let body = BoardPatch {
                name: edits.name,
                description: edits.description,
                phases: edits.phases,
                expected_revision,
            };
            busy.set(true);
            notice.set(None);
            let (project, key) = (project.clone(), key.clone());
            spawn(async move {
                let outcome = save_board(&project, &key, &body).await;
                busy.set(false);
                match outcome {
                    Ok(_) => refresh.call(()),
                    Err(error) => notice.set(Some(error.notice("saved"))),
                }
            });
        }
    };

    rsx! {
        main { class: "board-settings", "data-testid": "board-settings-page",
            header { class: "board-settings-header",
                h1 { "{name}" }
                span { class: "muted", "{source}" }
                if can_reset {
                    button { r#type: "button", "data-testid": "board-reset", disabled: busy(),
                        onclick: move |_| confirming.set(true), "Reset to default" }
                }
                if deletable {
                    button { r#type: "button", "data-testid": "board-delete", disabled: busy(),
                        onclick: move |_| confirming_delete.set(true), "Delete board" }
                }
            }
            if revision.is_none() {
                p { class: "muted", role: "status",
                    "This board has no revision yet, so it can't be changed here." }
            }
            if revision.is_some() && !can_edit {
                p { class: "muted", role: "status", "Only organization admins can change this board." }
            }
            for problem in &board.problems { p { class: "warning", "{problem}" } }
            if let Some(missing) = &missing {
                p { class: "warning", role: "alert", "Phase {missing} is not on this board." }
            }
            if confirming() {
                section { class: "board-reset-confirm confirmation", "data-testid": "board-reset-confirm",
                    h2 { "Reset {name} to default?" }
                    p { "Every change made to this board's name and phases is replaced with Factory's version." }
                    button { r#type: "button", disabled: busy(), onclick: move |_| confirming.set(false), "Cancel" }
                    button { class: "danger", r#type: "button", disabled: busy(),
                        onclick: {
                            let (project, key) = (project_id.clone(), board.key.clone());
                            move |_| {
                                let Some(expected_revision) = revision.filter(|_| writable) else {
                                    return;
                                };
                                busy.set(true);
                                notice.set(None);
                                let (project, key) = (project.clone(), key.clone());
                                spawn(async move {
                                    let outcome = reset_board(&project, &key, expected_revision).await;
                                    busy.set(false);
                                    match outcome {
                                        Ok(_) => {
                                            confirming.set(false);
                                            refresh.call(());
                                        }
                                        Err(error) => notice.set(Some(error.notice("reset"))),
                                    }
                                });
                            }
                        },
                        "Reset"
                    }
                }
            }
            if confirming_delete() {
                section { class: "board-delete-confirm confirmation", "data-testid": "board-delete-confirm",
                    h2 { "Delete {name}?" }
                    p { "This removes the board from the project. Its phases and settings are lost, and the board can't be restored from here." }
                    button { r#type: "button", "data-testid": "board-delete-cancel", disabled: busy(),
                        onclick: move |_| confirming_delete.set(false), "Cancel" }
                    button { class: "danger", r#type: "button", "data-testid": "board-delete-submit", disabled: busy(),
                        onclick: {
                            let (project, key) = (project_id.clone(), board.key.clone());
                            move |_| {
                                let Some(expected_revision) = revision.filter(|_| deletable) else {
                                    return;
                                };
                                busy.set(true);
                                notice.set(None);
                                let (project, key) = (project.clone(), key.clone());
                                spawn(async move {
                                    match delete_board(&project, &key, expected_revision).await {
                                        Ok(()) => {
                                            navigator.replace(Route::FactoryHome { project_id: project });
                                        }
                                        Err(error) => {
                                            busy.set(false);
                                            confirming_delete.set(false);
                                            notice.set(Some(error.notice("deleted")));
                                        }
                                    }
                                });
                            }
                        },
                        "Delete"
                    }
                }
            }
            match &current {
                Some(Notice::Stale) => rsx! {
                    section { class: "error", role: "alert", "data-testid": "board-stale",
                        h2 { "Someone else changed this board" }
                        p { "Reload to see their version. Your unsaved changes will be lost." }
                        button { r#type: "button", onclick: move |_| {
                            notice.set(None);
                            refresh.call(());
                        }, "Reload" }
                    }
                },
                Some(Notice::Text(message)) => rsx! { ErrorNotice { message: message.clone() } },
                None => rsx! {},
            }
            form { class: "board-settings-form", "data-testid": "board-settings-form", onsubmit: save,
                oninput: move |_| {
                    if matches!(&*notice.peek(), Some(Notice::Text(_))) {
                        notice.set(None);
                    }
                },
                label { r#for: "board-name", "Board name" }
                input { id: "board-name", name: "name", r#type: "text", required: true,
                    disabled: !writable || busy(), initial_value: name }
                label { r#for: "board-description", "Description" }
                input { id: "board-description", name: "description", r#type: "text",
                    placeholder: "Add a description", disabled: !writable || busy(),
                    initial_value: description }
                ol { class: "board-phases", "data-testid": "board-phases",
                    for (index, phase) in board.phases.iter().enumerate() {
                        li { key: "{phase.key}", "data-phase": "{phase.key}",
                            class: phase_class(phase, selected.as_deref()),
                            h2 { "{phase.name}" }
                            p { class: "muted", "Key {phase.key} · ", {kind_label(phase.kind)} }
                            label { r#for: "phase-{index}-name", "Phase name" }
                            input { id: "phase-{index}-name", name: "phase-{index}-name", r#type: "text",
                                required: true, disabled: !writable || busy(),
                                initial_value: phase.name.clone() }
                            label { r#for: "phase-{index}-description", "Phase description" }
                            input { id: "phase-{index}-description", name: "phase-{index}-description",
                                r#type: "text", placeholder: "Add a description",
                                disabled: !writable || busy(),
                                initial_value: phase.description.clone().unwrap_or_default() }
                        }
                    }
                }
                crate::ui::Button { primary: true, submit: true, test_id: "board-save", disabled: !writable || busy(),
                    "Save changes" }
            }
        }
    }
}
