use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::{JsCast, JsValue};

use crate::{
    screens::runs::{
        client::{self, Api as RunsApi, ApiError, RequestMethod, RequestSpec, list_url, run_url},
        common::{Empty, Failure, Loading},
        model::{ListQuery, Page, Run},
    },
    routes::Route,
};

const MAX_PROMPT_CHARS: usize = 32_000;
const MAX_MESSAGES: usize = 200;
const MAX_TRANSCRIPT_CHARS: usize = 200_000;
const MAX_PENDING_SSE_BYTES: usize = 64 * 1024;
const MAX_EVENTS_PER_PAGE: u64 = 500;
const MAX_EVENT_PAGES: usize = 40;
const MAX_RUNS: u64 = 50;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct RunContext {
    #[serde(flatten)]
    run: Run,
    #[serde(default)]
    ask_run_api: AskAvailability,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
struct AskAvailability {
    #[serde(default)]
    available: bool,
    unavailable_reason: Option<String>,
    default_model: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct Session {
    #[serde(default)]
    id: String,
    #[serde(default)]
    run_id: String,
    title: Option<String>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    model: Option<String>,
    active_turn: Option<ActiveTurn>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct ActiveTurn {
    #[serde(default)]
    id: String,
    #[serde(default)]
    input: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct SessionEvent {
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    event: String,
    #[serde(default)]
    properties: Value,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ToolCall {
    id: String,
    name: String,
    arguments: Option<Value>,
    output: Option<Value>,
    failed: bool,
    completed: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Message {
    #[default]
    Empty,
    User {
        turn_id: String,
        text: String,
    },
    Assistant {
        turn_id: String,
        text: String,
        tools: Vec<ToolCall>,
    },
    Notice(String),
}

impl Message {
    fn text(&self) -> &str {
        match self {
            Self::User { text, .. } | Self::Notice(text) => text,
            Self::Assistant { text, .. } => text,
            Self::Empty => "",
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Transcript {
    messages: Vec<Message>,
    next_seq: u64,
    active_turn: Option<String>,
    active_input: Option<String>,
    chars: usize,
}

impl Transcript {
    fn fresh() -> Self {
        Self {
            next_seq: 1,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy)]
struct AskState {
    transcript: Signal<Transcript>,
    busy: Signal<bool>,
    error: Signal<Option<String>>,
    generation: Signal<u64>,
    abort: Signal<Option<web_sys::AbortController>>,
    active_session: Signal<Option<String>>,
}

fn put<T: 'static>(signal: Signal<T>, value: T) {
    *signal.write_unchecked() = value;
}

fn edit<T: 'static>(signal: Signal<T>, change: impl FnOnce(&mut T)) {
    change(&mut *signal.write_unchecked());
}

impl AskState {
    fn generation(self) -> u64 {
        *self.generation.peek()
    }

    fn current(self, generation: u64) -> bool {
        self.generation() == generation
    }

    fn cancel_stream(self) {
        put(self.generation, self.generation().wrapping_add(1));
        self.detach();
    }

    fn detach(self) {
        if let Some(controller) = self.abort.write_unchecked().take() {
            controller.abort();
        }
    }

    fn fail(self, generation: u64, message: String) {
        if self.current(generation) {
            put(self.error, Some(message));
        }
    }

    fn finish(self, generation: u64) {
        if self.current(generation) {
            put(self.busy, false);
        }
    }

    fn apply(self, generation: u64, event: SessionEvent) {
        if !self.current(generation) {
            return;
        }
        edit(self.transcript, |transcript| {
            apply_event(transcript, event);
        });
    }
}

#[component]
pub(super) fn Ask(project_id: String, run_id: Option<String>) -> Element {
    let api = RunsApi::http();
    let revision = use_signal(|| 0_u64);
    let resource_api = api.clone();
    let resource_project = project_id.clone();
    let resource_run = run_id.clone();
    let resource_revision = revision();
    let context = use_resource(use_reactive!(|(
        resource_api,
        resource_project,
        resource_run,
        resource_revision
    )| {
        let _ = resource_revision;
        async move { load_context(&resource_api, &resource_project, resource_run).await }
    }));
    let snapshot = context.read();
    let route_key = run_id.as_deref().unwrap_or("global");
    let view_revision = *revision.peek();
    rsx! {
        main { class: "factory-ask",
            header { class: "factory-ask-header",
                h1 { "Ask Scarlett" }
                nav { aria_label: "Ask Scarlett navigation",
                    match &run_id {
                        Some(id) => rsx! {
                            Link { to: Route::RunDetail { project_id: project_id.clone(), run_id: id.clone(), query: String::new() }, "Open run" }
                        },
                        None => rsx! {
                            Link { to: Route::ParityRuns { project_id: project_id.clone(), query: String::new() }, "Choose a run" }
                        },
                    }
                    button { r#type: "button", onclick: move |_| {
                        let next = (*revision.peek()).wrapping_add(1);
                        put(revision, next);
                    }, "Refresh" }
                }
            }
            match &*snapshot {
                None => rsx! { Loading { label: "Loading Ask Scarlett…" } },
                Some(Err(error)) => rsx! { Failure {
                    title: "Couldn't load Ask Scarlett",
                    message: actionable(error, "load Ask Scarlett"),
                    on_retry: move |_| {
                        let next = (*revision.peek()).wrapping_add(1);
                        put(revision, next);
                    },
                } },
                Some(Ok(loaded)) => rsx! { Conversation {
                    key: "{project_id}/{route_key}/{view_revision}",
                    project_id: project_id.clone(),
                    api: api.clone(),
                    context: loaded.clone(),
                    requested_run: run_id.clone(),
                } },
            }
        }
    }
}

#[derive(Clone, PartialEq)]
struct LoadedContext {
    runs: Vec<RunContext>,
    sessions: Vec<Session>,
    selection_error: Option<String>,
}

async fn load_context(
    api: &RunsApi,
    project: &str,
    run_id: Option<String>,
) -> Result<LoadedContext, ApiError> {
    let runs = match run_id {
        Some(id) => vec![load_run(api, project, &id).await?],
        None => {
            let query = ListQuery {
                limit: MAX_RUNS,
                ..ListQuery::default()
            };
            let page: Page<RunContext> = json_request(
                api,
                RequestSpec::new(RequestMethod::Get, list_url(&query), project),
            )
            .await?;
            page.data
        }
    };
    let mut sessions = Vec::new();
    let mut selection_error = None;
    for run in &runs {
        match list_sessions(api, project, &run.run.id).await {
            Ok(page) => sessions.extend(page.data),
            Err(error) => {
                selection_error = Some(actionable(&error, "load Ask Scarlett sessions"));
                break;
            }
        }
    }
    sessions.sort_by(|left, right| {
        right
            .id
            .cmp(&left.id)
            .then_with(|| left.run_id.cmp(&right.run_id))
    });
    sessions.dedup_by(|left, right| left.id == right.id);
    Ok(LoadedContext {
        runs,
        sessions,
        selection_error,
    })
}

async fn load_run(api: &RunsApi, project: &str, id: &str) -> Result<RunContext, ApiError> {
    let response = api
        .transport()
        .execute(RequestSpec::new(RequestMethod::Get, run_url(id, ""), project))
        .await?;
    if !(200..300).contains(&response.status) {
        return Err(decode_error(response.status, &response.body));
    }
    serde_json::from_str(&response.body)
        .map_err(|error| ApiError::transport(error.to_string()))
}

async fn list_sessions(
    api: &RunsApi,
    project: &str,
    run_id: &str,
) -> Result<Page<Session>, ApiError> {
    json_request(
        api,
        RequestSpec::new(
            RequestMethod::Get,
            format!("{}sessions", run_url(run_id, "/")),
            project,
        ),
    )
    .await
}

async fn json_request<T: for<'de> Deserialize<'de>>(
    api: &RunsApi,
    request: RequestSpec,
) -> Result<T, ApiError> {
    let response = api.transport().execute(request).await?;
    if !(200..300).contains(&response.status) {
        return Err(decode_error(response.status, &response.body));
    }
    serde_json::from_str(&response.body).map_err(|error| ApiError::transport(error.to_string()))
}

fn decode_error(status: u16, body: &str) -> ApiError {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let first_error = parsed
        .as_ref()
        .and_then(|value| value.get("errors"))
        .and_then(Value::as_array)
        .and_then(|errors| errors.first());
    let message = first_error
        .and_then(|error| error.get("detail").or_else(|| error.get("message")))
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("message").and_then(Value::as_str))
        })
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("error").and_then(Value::as_str))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if body.trim().is_empty() {
                format!("Factory returned HTTP {status}.")
            } else {
                body.trim().to_owned()
            }
        });
    let code = first_error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("code").and_then(Value::as_str))
        })
        .map(str::to_owned);
    ApiError {
        status: Some(status),
        code,
        message,
    }
}

fn actionable(error: &ApiError, action: &str) -> String {
    match error.status {
        Some(401) => format!("Sign in again to {action}."),
        Some(403) => format!("Your account is not allowed to {action}."),
        Some(404) => format!(
            "The run or session no longer exists; refresh before trying to {action}."
        ),
        Some(409) => format!(
            "Another turn is active. Wait for it to finish or cancel it before you {action}."
        ),
        Some(501) => format!(
            "The server has not implemented the Scarlett session operation needed to {action} (HTTP 501). Enable the Scarlett session API, then refresh. Server detail: {}",
            error.message
        ),
        _ => format!("Could not {action}: {error}"),
    }
}

#[component]
fn Conversation(
    project_id: String,
    api: RunsApi,
    context: LoadedContext,
    requested_run: Option<String>,
) -> Element {
    let initial_run = requested_run.clone().or_else(|| {
        context
            .sessions
            .first()
            .map(|session| session.run_id.clone())
            .or_else(|| context.runs.first().map(|run| run.run.id.clone()))
    });
    let selected_run = use_signal({
        let initial_run = initial_run.clone();
        move || initial_run
    });
    let initial_session_id = context
        .sessions
        .iter()
        .find(|session| {
            selected_run
                .peek()
                .as_ref()
                .is_none_or(|run| &session.run_id == run)
        })
        .map(|session| session.id.clone());
    let selected_session = use_signal(move || initial_session_id);
    let transcript = use_signal(Transcript::fresh);
    let draft = use_signal(String::new);
    let busy = use_signal(|| false);
    let initial_error = context.selection_error.clone();
    let error = use_signal(move || initial_error);
    let generation = use_signal(|| 0_u64);
    let abort = use_signal(|| None::<web_sys::AbortController>);
    let active_session = use_signal(|| None::<String>);
    let reload = use_signal(|| 0_u64);
    let state = AskState {
        transcript,
        busy,
        error,
        generation,
        abort,
        active_session,
    };
    use_drop(move || state.cancel_stream());
    let effect_project = project_id.clone();
    let effect_api = api.clone();
    let effect_session = selected_session();
    let effect_reload = reload();
    use_effect(use_reactive!(|(
        effect_project,
        effect_api,
        effect_session,
        effect_reload
    )| {
        let _ = effect_reload;
        state.cancel_stream();
        let current_generation = state.generation();
        let Some(session) = effect_session.clone() else {
            return;
        };
        let project = effect_project.clone();
        let api = effect_api.clone();
        spawn(async move {
            match load_transcript(&api, &project, &session).await {
                Ok(events) => {
                    for event in events {
                        state.apply(current_generation, event);
                    }
                    if state.current(current_generation) {
                        attach(state, api, project, session, current_generation).await;
                    }
                }
                Err(failure) => state.fail(current_generation, failure),
            }
        });
    }));
    let run = selected_run().and_then(|id| {
        context
            .runs
            .iter()
            .find(|run| run.run.id == id)
            .cloned()
    });
    let sessions = context
        .sessions
        .iter()
        .filter(|session| {
            selected_run
                .peek()
                .as_ref()
                .is_none_or(|run| &session.run_id == run)
        })
        .cloned()
        .collect::<Vec<_>>();
    let current = transcript();
    let default_model = run
        .as_ref()
        .and_then(|run| run.ask_run_api.default_model.clone())
        .or_else(|| {
            sessions
                .iter()
                .find(|session| Some(&session.id) == selected_session.peek().as_ref())
                .and_then(|session| session.model.clone())
        });
    let submit_project = project_id.clone();
    let submit_api = api.clone();
    let cancel_project = project_id.clone();
    let cancel_api = api.clone();
    rsx! {
        section { class: "factory-ask-context", aria_label: "Run context",
            label { r#for: "ask-run", "Run" }
            select { id: "ask-run", value: selected_run().unwrap_or_default(),
                disabled: requested_run.is_some(),
                onchange: move |event| {
                    state.cancel_stream();
                    put(state.busy, false);
                    put(state.active_session, None);
                    put(selected_session, None);
                    put(transcript, Transcript::fresh());
                    put(error, None);
                    put(selected_run, (!event.value().is_empty()).then_some(event.value()));
                },
                option { value: "", "Select a run" }
                for item in context.runs.iter() {
                    option { key: "{item.run.id}", value: "{item.run.id}",
                        "{run_label(&item.run)} · {item.run.status()}"
                    }
                }
            }
            if let Some(run) = &run {
                p { "Status: {run.run.status()}" }
                if !run.ask_run_api.available {
                    if let Some(reason) = &run.ask_run_api.unavailable_reason {
                        p { role: "status", "Ask Scarlett is not ready for this run: {reason}" }
                    } else {
                        p { role: "status", "Ask Scarlett is not ready for this run." }
                    }
                }
                if let Some(model) = &run.ask_run_api.default_model {
                    p { "Default model: {model}" }
                }
            }
        }
        if context.runs.is_empty() {
            div { class: "factory-ask-empty",
                Empty { title: "No runs available", description: "Start a run before asking Scarlett for run-scoped help." }
                Link { to: Route::Start { project_id: project_id.clone(), workflow_id: None }, "Start a run" }
            }
        } else if selected_run().is_none() {
            Empty {
                title: "Choose a run",
                description: "Scarlett Ask sessions are scoped to a run so the assistant can use that run's context.",
            }
        }
        if !sessions.is_empty() {
            label { r#for: "ask-session", "Session" }
            select { id: "ask-session", value: selected_session().unwrap_or_default(),
                onchange: move |event| {
                    state.cancel_stream();
                    put(state.busy, false);
                    put(state.active_session, None);
                    put(transcript, Transcript::fresh());
                    put(error, None);
                    put(selected_session, (!event.value().is_empty()).then_some(event.value()));
                },
                option { value: "", "New session" }
                for session in sessions.iter() {
                    option { key: "{session.id}", value: "{session.id}",
                        "{session_title(&session)} · {session.status}"
                    }
                }
            }
        } else if selected_run().is_some() {
            Empty {
                title: "No Ask Scarlett session yet",
                description: "Send a prompt to create a session bound to this run.",
            }
        }
        div { class: "factory-ask-transcript", aria_live: "polite",
            if current.messages.is_empty() {
                p { class: "muted", "No messages in this session." }
            }
            for (index, message) in current.messages.iter().enumerate() {
                article { key: "{index}", class: "factory-ask-message", "data-role": role(message),
                    match message {
                        Message::Assistant { text, tools, .. } => rsx! {
                            if !text.is_empty() { p { "{text}" } }
                            for tool in tools.iter() {
                                div { class: "factory-ask-tool", "data-state": tool_state(tool),
                                    strong { "{tool.name}" }
                                    if let Some(arguments) = &tool.arguments {
                                        pre { "{arguments}" }
                                    }
                                    if let Some(output) = &tool.output {
                                        pre { "{output}" }
                                    }
                                }
                            }
                        },
                        _ => rsx! { p { "{message.text()}" } },
                    }
                }
            }
            if *busy.peek() {
                p { role: "status", "Scarlett is working…" }
            }
            if let Some(turn) = &current.active_turn {
                div { class: "factory-ask-active-turn", "Active turn: {turn}" }
            } else if let Some(turn) = sessions.iter().find(|session| {
                Some(&session.id) == selected_session.peek().as_ref()
            }).and_then(|session| session.active_turn.clone()) {
                div { class: "factory-ask-active-turn",
                    "Active turn: {turn.id}"
                    if !turn.input.trim().is_empty() {
                        span { " — {turn.input}" }
                    }
                }
            }
        }
        if let Some(message) = error() {
            p { role: "alert", "{message}" }
        }
        form { class: "factory-ask-composer",
            onsubmit: move |event| {
                event.prevent_default();
                let prompt = draft.peek().trim().to_owned();
                if prompt.is_empty() || *busy.peek() {
                    return;
                }
                if prompt.chars().count() > MAX_PROMPT_CHARS {
                    put(error, Some(format!("Prompt must be at most {MAX_PROMPT_CHARS} characters.")));
                    return;
                }
                let Some(run) = selected_run.peek().clone() else {
                    put(error, Some("Choose a run before sending an Ask Scarlett prompt.".into()));
                    return;
                };
                put(busy, true);
                put(error, None);
                state.cancel_stream();
                let current_generation = state.generation();
                let creating = selected_session.peek().is_none();
                if creating {
                    put(transcript, Transcript::fresh());
                }
                edit(transcript, |transcript| {
                    push_message(
                        transcript,
                        Message::User {
                            turn_id: String::new(),
                            text: prompt.clone(),
                        },
                    );
                });
                put(draft, String::new());
                let project = submit_project.clone();
                let client = submit_api.clone();
                let session = selected_session.peek().clone();
                let model = default_model.clone();
                spawn(async move {
                    let result = submit(
                        state,
                        client,
                        project,
                        session,
                        run,
                        prompt,
                        model,
                        current_generation,
                    )
                    .await;
                    if state.current(current_generation) {
                        match result {
                            Ok(id) => {
                                if selected_session.peek().is_none() {
                                    put(selected_session, Some(id));
                                }
                            }
                            Err(failure) if !matches!(failure.as_str(), "Turn cancelled." | "The event stream was interrupted.") => {
                                state.fail(current_generation, failure)
                            }
                            Err(_) => {}
                        }
                        state.finish(current_generation);
                    }
                });
            },
            label { r#for: "ask-prompt", "Prompt" }
            textarea { id: "ask-prompt", rows: 4, value: "{draft}",
                placeholder: "Ask about this run",
                disabled: selected_run().is_none(),
                oninput: move |event| put(draft, event.value()),
            }
            div { class: "factory-ask-actions",
                button { r#type: "submit", disabled: *busy.read() || selected_run().is_none(), "Send" }
                if *busy.read() || current.active_turn.is_some() {
                    button { r#type: "button",
                    onclick: move |_| {
                        let session = state.active_session.peek().clone().or_else(|| selected_session.peek().clone());
                        let turn = transcript.peek().active_turn.clone();
                        let project = cancel_project.clone();
                        let client = cancel_api.clone();
                        state.cancel_stream();
                        let cancel_generation = state.generation();
                        put(state.busy, false);
                        put(state.active_session, None);
                        if let (Some(session), Some(turn)) = (session, turn) {
                            spawn(async move {
                                let result = interrupt(&client, &project, &session, &turn).await;
                                if state.current(cancel_generation) {
                                    match result {
                                        Ok(()) => put(error, Some("Cancel requested; waiting for the turn to stop.".into())),
                                        Err(failure) => put(error, Some(failure)),
                                    }
                                    let next = (*reload.peek()).wrapping_add(1);
                                    put(reload, next);
                                }
                            });
                        } else {
                            put(error, Some("The request was stopped locally. Refresh before sending another prompt.".into()));
                        }
                    },
                        "Cancel"
                    }
                }
            }
        }
    }
}

fn session_title(session: &Session) -> String {
    session
        .title
        .clone()
        .unwrap_or_else(|| session.id.clone())
}

fn run_label(run: &Run) -> String {
    if run.title.trim().is_empty() {
        run.id.clone()
    } else {
        run.title.clone()
    }
}

fn role(message: &Message) -> &'static str {
    match message {
                        Message::User { .. } => "user",
        Message::Assistant { .. } => "assistant",
        Message::Notice(_) => "notice",
        Message::Empty => "empty",
    }
}

fn tool_state(tool: &ToolCall) -> &'static str {
    if tool.failed {
        "failed"
    } else if tool.completed {
        "completed"
    } else {
        "running"
    }
}

fn property<'a>(event: &'a SessionEvent, name: &str) -> Option<&'a str> {
    event.properties.get(name)?.as_str()
}

fn apply_event(transcript: &mut Transcript, event: SessionEvent) {
    if event.seq > 0 {
        if event.seq < transcript.next_seq {
            return;
        }
        transcript.next_seq = event.seq.saturating_add(1);
    }
    let turn_id = property(&event, "turn_id").unwrap_or_default().to_owned();
    match event.event.as_str() {
        "run.session.turn.started" => {
            transcript.active_turn = (!turn_id.is_empty()).then_some(turn_id.clone());
            transcript.active_input = property(&event, "input").map(str::to_owned);
            if let Some(index) = transcript.messages.iter().position(|message| {
                matches!(message, Message::User { turn_id: id, .. } if id.is_empty())
            }) {
                let Message::User { turn_id: optimistic_id, .. } = &mut transcript.messages[index] else {
                    unreachable!()
                };
                *optimistic_id = turn_id.clone();
            } else if let Some(input) = transcript.active_input.clone() {
                push_message(
                    transcript,
                    Message::User {
                        turn_id,
                        text: input,
                    },
                );
            }
        }
        "run.session.user_message" => {
            if let Some(text) = property(&event, "text") {
                if !transcript.messages.iter().any(|message| {
                    matches!(message, Message::User { turn_id: id, .. } if id == &turn_id)
                }) {
                    push_message(
                        transcript,
                        Message::User {
                            turn_id,
                            text: text.to_owned(),
                        },
                    );
                }
            }
        }
        "run.session.assistant_delta" => {
            if let Some(delta) = property(&event, "delta") {
                let (text, _) = assistant_mut(transcript, &turn_id);
                text.push_str(delta);
            }
        }
        "run.session.assistant_message" => {
            let (assistant_text, _) = assistant_mut(transcript, &turn_id);
            if let Some(text) = property(&event, "text") {
                if assistant_text != text {
                    *assistant_text = text.to_owned();
                }
            }
        }
        "run.session.tool_call.started" => {
            let id = property(&event, "tool_call_id").unwrap_or_default().to_owned();
            let name = property(&event, "tool_name").unwrap_or("tool").to_owned();
            let arguments = event.properties.get("arguments").cloned();
            let (_, tools) = assistant_mut(transcript, &turn_id);
            if let Some(tool) = tools.iter_mut().find(|tool| tool.id == id) {
                tool.name = name;
                tool.arguments = arguments;
            } else {
                tools.push(ToolCall {
                    id,
                    name,
                    arguments,
                    ..ToolCall::default()
                });
            }
            trim_tools(transcript, &turn_id);
        }
        "run.session.tool_call.completed" => {
            let id = property(&event, "tool_call_id").unwrap_or_default();
            let output = event.properties.get("output").cloned();
            let failed = event
                .properties
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (_, tools) = assistant_mut(transcript, &turn_id);
            if let Some(tool) = tools.iter_mut().find(|tool| tool.id == id) {
                tool.output = output;
                tool.failed = failed;
                tool.completed = true;
            } else {
                tools.push(ToolCall {
                    id: id.to_owned(),
                    name: property(&event, "tool_name").unwrap_or("tool").to_owned(),
                    output,
                    failed,
                    completed: true,
                    ..ToolCall::default()
                });
            }
        }
        "run.session.turn.failed" => {
            let message = property(&event, "error").unwrap_or("The turn failed.").to_owned();
            transcript.active_turn = None;
            transcript.active_input = None;
            push_message(transcript, Message::Notice(message));
        }
        "run.session.turn.interrupted" => {
            transcript.active_turn = None;
            transcript.active_input = None;
            push_message(transcript, Message::Notice("Turn cancelled.".to_owned()));
        }
        "run.session.turn.succeeded" => {
            transcript.active_turn = None;
            transcript.active_input = None;
        }
        _ => {}
    }
    trim_transcript(transcript);
}

fn assistant_mut<'a>(transcript: &'a mut Transcript, turn_id: &str) -> (&'a mut String, &'a mut Vec<ToolCall>) {
    if let Some(index) = transcript.messages.iter().position(|message| {
        matches!(message, Message::Assistant { turn_id: id, .. } if id == turn_id)
    }) {
        let Message::Assistant { text, tools, .. } = &mut transcript.messages[index] else {
            unreachable!()
        };
        return (text, tools);
    }
    push_message(
        transcript,
        Message::Assistant {
            turn_id: turn_id.to_owned(),
            text: String::new(),
            tools: Vec::new(),
        },
    );
    let message = transcript.messages.last_mut().expect("message was just pushed");
    let Message::Assistant { text, tools, .. } = message else {
        unreachable!()
    };
    (text, tools)
}

fn push_message(transcript: &mut Transcript, message: Message) {
    transcript.chars = transcript
        .chars
        .saturating_add(message.text().chars().count());
    transcript.messages.push(message);
    if transcript.messages.len() > MAX_MESSAGES {
        transcript.messages.remove(0);
    }
}

fn trim_tools(transcript: &mut Transcript, turn_id: &str) {
    if let Some(Message::Assistant { tools, .. }) = transcript.messages.iter_mut().find(|message| {
        matches!(message, Message::Assistant { turn_id: id, .. } if id == turn_id)
    }) {
        if tools.len() > 64 {
            tools.drain(..tools.len() - 64);
        }
    }
}

fn trim_transcript(transcript: &mut Transcript) {
    while transcript.chars > MAX_TRANSCRIPT_CHARS && transcript.messages.len() > 1 {
        let removed = transcript.messages.remove(0);
        transcript.chars = transcript
            .chars
            .saturating_sub(removed.text().chars().count());
    }
}

async fn load_transcript(
    api: &RunsApi,
    project: &str,
    session_id: &str,
) -> Result<Vec<SessionEvent>, String> {
    let mut events = Vec::new();
    let mut since = 1_u64;
    for _ in 0..MAX_EVENT_PAGES {
        let page: Page<SessionEvent> = json_request(
            api,
            RequestSpec::new(
                RequestMethod::Get,
                format!(
                    "/api/v1/sessions/{}/events?since_seq={since}&limit={MAX_EVENTS_PER_PAGE}",
                    client::encode(session_id)
                ),
                project,
            ),
        )
        .await
        .map_err(|error| actionable(&error, "load this session's messages"))?;
        let count = page.data.len();
        let last = page.data.last().map(|event| event.seq);
        let has_more = page.meta.has_more;
        events.extend(page.data);
        if !has_more || count == 0 {
            return Ok(events);
        }
        let next = last.map(|seq| seq.saturating_add(1)).unwrap_or(since);
        if next == since {
            return Err("The session event pagination did not advance.".into());
        }
        since = next;
    }
    Err("This session has too many events to load safely.".into())
}

async fn create_session(
    api: &RunsApi,
    project: &str,
    run_id: &str,
    model: Option<String>,
) -> Result<Session, String> {
    let mut body = json!({"title": "Ask Scarlett"});
    if let Some(model) = model.filter(|model| !model.trim().is_empty()) {
        body["model"] = Value::String(model);
    }
    json_request(
        api,
        RequestSpec {
            method: RequestMethod::Post,
            url: format!("{}/sessions", run_url(run_id, "")),
            project: project.to_owned(),
            accept: "application/json".into(),
            body: Some(body),
        },
    )
    .await
    .map_err(|error| actionable(&error, "create an Ask Scarlett session"))
}

async fn interrupt(
    api: &RunsApi,
    project: &str,
    session_id: &str,
    turn_id: &str,
) -> Result<(), String> {
    let response = api
        .transport()
        .execute(RequestSpec {
            method: RequestMethod::Post,
            url: format!(
                "/api/v1/sessions/{}/turns/{}/interrupt",
                client::encode(session_id),
                client::encode(turn_id)
            ),
            project: project.to_owned(),
            accept: "application/json".into(),
            body: None,
        })
        .await
        .map_err(|error| actionable(&error, "cancel this turn"))?;
    if !(200..300).contains(&response.status) {
        return Err(actionable(
            &decode_error(response.status, &response.body),
            "cancel this turn",
        ));
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
async fn attach(
    state: AskState,
    _api: RunsApi,
    project: String,
    session_id: String,
    generation: u64,
) {
    let since = state.transcript.peek().next_seq;
    let Ok(controller) = web_sys::AbortController::new() else {
        state.fail(generation, "The browser could not start live updates.".into());
        return;
    };
    put(state.abort, Some(controller.clone()));
    let url = format!(
        "/api/v1/sessions/{}/attach?since_seq={since}",
        client::encode(&session_id)
    );
    let response = match gloo_net::http::Request::get(&url)
        .header("accept", "text/event-stream")
        .header("X-Scarlett-Project", &project)
        .abort_signal(Some(&controller.signal()))
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            state.fail(
                generation,
                format!("Could not attach to live updates: {error}"),
            );
            return;
        }
    };
    if !response.ok() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        state.fail(
            generation,
            actionable(&decode_error(status, &body), "attach to live updates"),
        );
        return;
    }
    let Some(body) = response.body() else {
        state.fail(generation, "The live update response had no body.".into());
        return;
    };
    let reader = match web_sys::ReadableStreamDefaultReader::new(&body) {
        Ok(reader) => reader,
        Err(_) => {
            state.fail(generation, "The browser could not read live updates.".into());
            return;
        }
    };
    let result = read_stream(&reader, |event| state.apply(generation, event)).await;
    let _ = reader.cancel();
    reader.release_lock();
    if state.current(generation) {
        put(state.abort, None);
        if let Err(error) = result {
            state.fail(generation, error);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn attach(
    state: AskState,
    _api: RunsApi,
    _project: String,
    _session_id: String,
    generation: u64,
) {
    state.fail(
        generation,
        "Live Ask Scarlett updates require the browser build.".into(),
    );
}

#[cfg(target_arch = "wasm32")]
async fn submit(
    state: AskState,
    api: RunsApi,
    project: String,
    session_id: Option<String>,
    run_id: String,
    prompt: String,
    model: Option<String>,
    generation: u64,
) -> Result<String, String> {
    let result = submit_inner(
        state,
        api,
        project,
        session_id,
        run_id,
        prompt,
        model,
        generation,
    )
    .await;
    if state.current(generation) {
        put(state.abort, None);
        put(state.active_session, None);
    }
    result
}

#[cfg(target_arch = "wasm32")]
async fn submit_inner(
    state: AskState,
    api: RunsApi,
    project: String,
    session_id: Option<String>,
    run_id: String,
    prompt: String,
    model: Option<String>,
    generation: u64,
) -> Result<String, String> {
    let session = match session_id {
        Some(id) => id,
        None => {
            let created = create_session(&api, &project, &run_id, model).await?;
            if !state.current(generation) {
                return Err("Turn cancelled.".into());
            }
            created.id
        }
    };
    put(state.active_session, Some(session.clone()));
    let Ok(controller) = web_sys::AbortController::new() else {
        return Err("The browser could not start this turn.".into());
    };
    put(state.abort, Some(controller.clone()));
    let url = format!("/api/v1/sessions/{}/turns", client::encode(&session));
    let response = match gloo_net::http::Request::post(&url)
        .header("accept", "text/event-stream")
        .header("X-Scarlett-Project", &project)
        .abort_signal(Some(&controller.signal()))
        .json(&json!({"input": prompt}))
        .map_err(|error| error.to_string())?
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            return Err(if state.current(generation) {
                format!("Could not send this prompt: {error}")
            } else {
                "Turn cancelled.".into()
            });
        }
    };
    if !response.ok() {
        let status = response.status();
        let active = response
            .headers()
            .get("x-scarlett-active-turn-id")
            .filter(|id| !id.is_empty());
        let body = response.text().await.unwrap_or_default();
        let mut message = actionable(&decode_error(status, &body), "send this prompt");
        if let Some(active) = active {
            if state.current(generation) {
                edit(state.transcript, |transcript| {
                    transcript.active_turn = Some(active);
                });
            }
            message.push_str(" The active turn is shown below; cancel it or wait for it to finish.");
        }
        return Err(message);
    }
    let turn_id = response
        .headers()
        .get("x-scarlett-turn-id")
        .filter(|id| !id.is_empty());
    if let Some(turn_id) = turn_id {
        if state.current(generation) {
            edit(state.transcript, |transcript| {
                transcript.active_turn = Some(turn_id);
            });
        }
    }
    let body = response
        .body()
        .ok_or_else(|| "The turn response had no event stream.".to_owned())?;
    let reader = web_sys::ReadableStreamDefaultReader::new(&body)
        .map_err(|_| "The browser could not read this turn's event stream.".to_owned())?;
    let result = read_stream(&reader, |event| state.apply(generation, event)).await;
    let _ = reader.cancel();
    reader.release_lock();
    if !state.current(generation) {
        return Ok(session);
    }
    result?;
    Ok(session)
}

#[cfg(not(target_arch = "wasm32"))]
async fn submit(
    _state: AskState,
    _api: RunsApi,
    _project: String,
    _session_id: Option<String>,
    _run_id: String,
    _prompt: String,
    _model: Option<String>,
    _generation: u64,
) -> Result<String, String> {
    Err("Ask Scarlett turns require the browser build.".into())
}

#[cfg(target_arch = "wasm32")]
async fn read_stream(
    reader: &web_sys::ReadableStreamDefaultReader,
    mut on_event: impl FnMut(SessionEvent),
) -> Result<(), String> {
    use wasm_bindgen_futures::JsFuture;

    let decoder = web_sys::TextDecoder::new()
        .map_err(|_| "Could not create a stream decoder.".to_owned())?;
    let options = web_sys::TextDecodeOptions::new();
    options.set_stream(true);
    let mut pending = String::new();
    loop {
        let result = JsFuture::from(reader.read())
            .await
            .map_err(|_| "The event stream was interrupted.".to_owned())?;
        let done = js_sys::Reflect::get(&result, &JsValue::from_str("done"))
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if done {
            break;
        }
        let value = js_sys::Reflect::get(&result, &JsValue::from_str("value"))
            .map_err(|_| "The event stream returned an invalid chunk.".to_owned())?;
        let bytes = value
            .dyn_into::<js_sys::Uint8Array>()
            .map_err(|_| "The event stream returned an invalid chunk.".to_owned())?;
        pending.push_str(
            &decoder
                .decode_with_js_u8_array_and_options(&bytes, &options)
                .map_err(|_| "The event stream was not valid UTF-8.".to_owned())?,
        );
        drain_frames(&mut pending, &mut on_event)?;
        if pending.len() > MAX_PENDING_SSE_BYTES {
            return Err("The event stream exceeded the pending frame size limit.".into());
        }
    }
    pending.push_str(
        &decoder
            .decode()
            .map_err(|_| "The event stream was not valid UTF-8.".to_owned())?,
    );
    drain_frames(&mut pending, &mut on_event)?;
    if !pending.trim().is_empty() {
        accept_frame(&pending, &mut on_event)?;
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn drain_frames(
    pending: &mut String,
    on_event: &mut impl FnMut(SessionEvent),
) -> Result<(), String> {
    let mut consumed = 0;
    while let Some((index, width)) = next_frame(&pending[consumed..]) {
        if index > MAX_PENDING_SSE_BYTES {
            return Err("The event stream contained an oversized frame.".into());
        }
        let frame_end = consumed.saturating_add(index);
        accept_frame(&pending[consumed..frame_end], on_event)?;
        consumed = frame_end.saturating_add(width);
    }
    pending.drain(..consumed);
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn next_frame(pending: &str) -> Option<(usize, usize)> {
    let lf = pending.find("\n\n").map(|index| (index, 2));
    let crlf = pending.find("\r\n\r\n").map(|index| (index, 4));
    match (lf, crlf) {
        (Some(left), Some(right)) if left.0 <= right.0 => Some(left),
        (Some(_), Some(right)) => Some(right),
        (Some(frame), None) | (None, Some(frame)) => Some(frame),
        (None, None) => None,
    }
}

#[cfg(target_arch = "wasm32")]
fn accept_frame(
    frame: &str,
    on_event: &mut impl FnMut(SessionEvent),
) -> Result<(), String> {
    if frame.len() > MAX_PENDING_SSE_BYTES {
        return Err("The event stream contained an oversized frame.".into());
    }
    let mut data = Vec::new();
    for raw in frame.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(value) = line.strip_prefix("data:") {
            data.push(value.strip_prefix(' ').unwrap_or(value));
        } else if line == "data" {
            data.push("");
        }
    }
    if data.is_empty() {
        return Ok(());
    }
    let event = serde_json::from_str::<SessionEvent>(&data.join("\n"))
        .map_err(|error| format!("The event stream contained invalid JSON: {error}"))?;
    on_event(event);
    Ok(())
}
