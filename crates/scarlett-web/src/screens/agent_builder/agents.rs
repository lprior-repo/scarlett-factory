use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use dioxus::{dioxus_core::Task, prelude::*, router::Navigator};
use serde_json::{Value, json};

#[cfg(test)]
use super::api::StreamEvent;
use super::api::{BuilderClient, ClientError, encode};
use super::common::{
    STREAM_RETRY_TEST_ID, can_use_favorites, can_write_agents, send_blocked, sleep_ms,
    subscribe_stream, thread_id_for, update_thread_history, visible_error,
};
use super::model::*;
use super::{AccessContext, ScreenContext};

const AGENTS_PATH: &str = "/agent-builder/agents";
const CREATE_PATH: &str = "/agent-builder/agents/create";
const AUTOSAVE_DELAY_MS: u64 = 600;
const EXAMPLES: [(&str, &str); 4] = [
    (
        "Support triage",
        "Build an agent that triages incoming customer support emails. Classify urgency, route to the right team, and draft a polite first reply that asks for missing details.",
    ),
    (
        "Standup bot",
        "Build an agent that runs an async Slack standup. It pings each team member in the morning, collects what they did, what they will do, and any blockers, then posts a concise summary in #standup.",
    ),
    (
        "PR reviewer",
        "Build an agent that reviews TypeScript pull requests on GitHub. Look for type-safety issues, missing tests, and inconsistent patterns. Leave inline review comments with concrete suggestions.",
    ),
    (
        "Onboarding tutor",
        "Build an agent that onboards new engineers to our codebase. It explains the architecture, points to the right docs, and answers questions in plain English with code examples.",
    ),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct AgentForm {
    name: String,
    description: String,
    instructions: String,
    visibility: String,
}

impl AgentForm {
    fn from_agent(agent: &StoredAgent) -> Self {
        Self {
            name: agent.name.clone().unwrap_or_default(),
            description: agent.description.clone().unwrap_or_default(),
            instructions: agent.instructions.clone().unwrap_or_default(),
            visibility: agent.visibility.clone().unwrap_or_else(|| "private".into()),
        }
    }

    fn update(&self) -> UpdateAgentInput {
        UpdateAgentInput {
            name: Some(self.name.clone()),
            description: Some(self.description.clone()),
            instructions: Some(self.instructions.clone()),
            visibility: Some(self.visibility.clone()),
            model: None,
            auto_publish: true,
        }
    }
}

fn clear_pending<T>(pending: &Rc<RefCell<Option<(u64, T)>>>, revision: u64) {
    let matches = pending
        .borrow()
        .as_ref()
        .is_some_and(|(current, _)| *current == revision);
    if matches {
        *pending.borrow_mut() = None;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SaveState {
    Idle,
    Saving,
    Saved,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ChatState {
    messages: Vec<Value>,
    running: bool,
    subscribed: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SubmitKey {
    Submit,
    Newline,
    Ignored,
}

fn submit_key(key: &str, shift: bool, composing: bool, pending: bool) -> SubmitKey {
    if key != "Enter" || composing || pending {
        SubmitKey::Ignored
    } else if shift {
        SubmitKey::Newline
    } else {
        SubmitKey::Submit
    }
}

fn agent_description(agent: &StoredAgent) -> &str {
    agent.description.as_deref().unwrap_or("No description")
}

fn filtered_agents(agents: &[StoredAgent], query: &str) -> Vec<StoredAgent> {
    agents
        .iter()
        .filter(|agent| {
            matches_search(
                agent.display_name(),
                agent.description.as_deref().unwrap_or_default(),
                query,
            )
        })
        .cloned()
        .collect()
}

fn agent_path(id: &str, mode: &str) -> String {
    format!("{AGENTS_PATH}/{}/{mode}", encode(id))
}

fn create_input(
    id: String,
    message: &str,
    settings: &BuilderSettings,
    access: &AccessContext,
) -> CreateAgentInput {
    CreateAgentInput {
        id,
        name: truncate_name(message),
        instructions: String::new(),
        tools: BTreeMap::new(),
        agents: BTreeMap::new(),
        workflows: BTreeMap::new(),
        skills: BTreeMap::new(),
        visibility: "private".into(),
        model: Some(starter_model(settings)),
        request_context_schema: access.auth_enabled.then(request_context_schema),
    }
}

fn starter_model(settings: &BuilderSettings) -> Value {
    let policy = settings.model_policy.as_ref();
    let active = policy
        .and_then(|value| value.get("active"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if active {
        if let Some(default) = policy.and_then(|value| value.get("default")) {
            let provider = default
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("google");
            let model = default
                .get("modelId")
                .or_else(|| default.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("gemini-2.5-flash");
            return json!({"provider": provider, "name": model});
        }
    }
    json!({"provider": "google", "name": "gemini-2.5-flash"})
}

fn request_context_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"user": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "email": {"type": "string"},
                "name": {"type": "string"},
                "avatarUrl": {"type": "string"},
                "roles": {"type": "array", "items": {"type": "string"}},
                "permissions": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["id"]
        }},
        "required": ["user"]
    })
}

fn subscribe_input(access: &AccessContext, agent_id: &str, builder: bool) -> SubscribeInput {
    SubscribeInput {
        resource_id: access
            .user_id
            .clone()
            .unwrap_or_else(|| agent_id.to_owned()),
        thread_id: if builder {
            format!("agent-builder-{agent_id}")
        } else {
            thread_id_for(access, agent_id)
        },
        with_run_status: true,
        with_initial_history: true,
    }
}

fn send_input(
    access: &AccessContext,
    agent_id: &str,
    thread_id: String,
    message: String,
) -> SendMessageInput {
    SendMessageInput {
        resource_id: access
            .user_id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| agent_id.to_owned()),
        thread_id,
        message,
        if_idle: json!({"streamOptions": {"requestContext": {}, "clientTools": {}}}),
    }
}

fn abort_input(access: &AccessContext, agent_id: &str, thread_id: String) -> AbortThreadInput {
    AbortThreadInput {
        resource_id: access
            .user_id
            .clone()
            .unwrap_or_else(|| agent_id.to_owned()),
        thread_id,
        clear_pending_signals: true,
    }
}

fn apply_stream(chat: &mut ChatState, events: &[super::StreamEvent]) {
    for event in events {
        let super::StreamEvent::Data(chunk) = event else {
            continue;
        };
        match chunk.get("type").and_then(Value::as_str) {
            Some("thread-history") => {
                if let Some(payload) = chunk.get("payload") {
                    update_thread_history(&mut chat.messages, payload);
                    chat.running = payload.get("activeRunId").and_then(Value::as_str).is_some();
                }
            }
            Some("thread-run-status") => {
                chat.running = chunk
                    .get("payload")
                    .and_then(|payload| payload.get("status"))
                    .and_then(Value::as_str)
                    == Some("suspended");
            }
            Some("text-delta" | "text") => {
                let (id, text) = super::common::text_delta(chunk);
                super::common::append_assistant_text(&mut chat.messages, id, text);
            }
            Some("finish" | "error") => chat.running = false,
            _ => {}
        }
    }
}

fn draft_restore(chat: &mut ChatState, draft: &mut String, message: String) {
    if let Some(index) = chat
        .messages
        .iter()
        .rposition(|item| message_role(item) == "user" && message_text(item) == message)
    {
        chat.messages.remove(index);
    }
    if draft.is_empty() {
        *draft = message;
    }
}

fn message_text(message: &Value) -> String {
    super::common::message_text(message)
}

fn message_role(message: &Value) -> &str {
    message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("assistant")
}

fn new_id() -> Result<String, ClientError> {
    web_sys::window()
        .and_then(|window| window.crypto().ok())
        .map(|crypto| crypto.random_uuid())
        .ok_or_else(|| ClientError::new(None, "A secure random id is unavailable."))
}

fn navigate(navigator: &Navigator, path: String) {
    if let Some(external) = navigator.push(path) {
        tracing::warn!(?external, "Expected local route");
    }
}

fn replace(navigator: &Navigator, path: &str) {
    if let Some(external) = navigator.replace(path) {
        tracing::warn!(?external, "Expected local route");
    }
}

#[component]
fn ErrorRetry(message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "builder-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
fn Loading() -> Element {
    rsx! { p { class: "builder-loading", role: "status", "Loading…" } }
}

pub fn builder_root(client: BuilderClient, context: ScreenContext) -> Element {
    rsx! { BuilderRoot { client, context } }
}

#[component]
fn BuilderRoot(client: BuilderClient, context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let access = context.access.clone();
    let root_client = client.clone();
    let mut agents = use_resource(move || {
        let client = root_client.clone();
        let access = access.clone();
        async move {
            let filters = AgentFilters {
                author_id: access.user_id.clone(),
                ..Default::default()
            };
            client.list_agents(filters).await
        }
    });
    use_effect(move || {
        if let Some(Ok(agents)) = &*agents.read() {
            replace(&navigator, root_redirect(!agents.is_empty()));
        }
    });
    match &*agents.read() {
        None => rsx! { main { class: "builder-root", Loading {} } },
        Some(Err(error)) => rsx! {
            main { class: "builder-root",
                ErrorRetry {
                    message: super::common::visible_error(error),
                    on_retry: move |_| agents.restart(),
                }
            }
        },
        Some(Ok(_)) => rsx! { main { class: "builder-root", Loading {} } },
    }
}

pub fn agents_list(client: BuilderClient, context: ScreenContext) -> Element {
    rsx! { AgentsList { client, context } }
}

#[component]
fn AgentsList(client: BuilderClient, context: ScreenContext) -> Element {
    let access = context.access;
    let mut search = use_signal(String::new);
    let mut favorite_error = use_signal(|| None::<String>);
    let load_access = access.clone();
    let load_client = client.clone();
    let mut agents = use_resource(move || {
        let client = load_client.clone();
        let access = load_access.clone();
        async move {
            client
                .list_agents(AgentFilters {
                    author_id: access.user_id.clone(),
                    ..Default::default()
                })
                .await
        }
    });
    let loaded = agents.read();
    let body = if agents.state()() == UseResourceState::Pending {
        rsx! { Loading {} }
    } else {
        match &*loaded {
            None => rsx! { Loading {} },
            Some(Err(error)) => {
                let message = if error.status == Some(401) {
                    "Your session has expired. Sign in again.".to_owned()
                } else if error.status == Some(403) {
                    "You do not have permission to view agents.".to_owned()
                } else {
                    format!("Failed to load agents: {}", visible_error(error))
                };
                rsx! { ErrorRetry { message, on_retry: move |_| agents.restart() } }
            }
            Some(Ok(items)) if items.is_empty() => rsx! {
                section { class: "builder-empty",
                    h2 { "No agents yet" }
                    p { "Start building your first agent with the Agent Builder." }
                    if can_write_agents(&access) {
                        Link { to: CREATE_PATH, "Create an agent" }
                    }
                }
            },
            Some(Ok(items)) => {
                let filtered = filtered_agents(items, &search());
                if filtered.is_empty() {
                    rsx! {
                        section { class: "builder-empty",
                            h2 { "No agents match your search" }
                            p { "Try a different name or description." }
                        }
                    }
                } else {
                    rsx! {
                        ul { class: "agent-list", aria_label: "Agents",
                            for agent in filtered {
                                li { key: "{agent.id}", class: "agent-row",
                                    Link { to: agent_path(&agent.id, "view"), class: "agent-row-link",
                                        if let Some(avatar) = agent.avatar_url() {
                                            img { src: "{avatar}", alt: "", class: "agent-avatar" }
                                        }
                                        strong { "{agent.display_name()}" }
                                        if agent.visibility.as_deref() == Some("private") {
                                            span { aria_label: "Private agent", title: "Only visible to you", "Private" }
                                        }
                                        span { "{agent_description(&agent)}" }
                                        if let Some(author) = agent.author_label() {
                                            span { class: "agent-author", "{author}" }
                                        }
                                    }
                                    if can_use_favorites(&access) {
                                        if access.auth_enabled && !access.authenticated {
                                            span { role: "status", "Sign in to star this agent" }
                                        } else {
                                            button {
                                                r#type: "button",
                                                aria_label: if agent.is_favorited { "Unstar agent" } else { "Star agent" },
                                                onclick: {
                                                    let client = client.clone();
                                                    let id = agent.id.clone();
                                                    let next = !agent.is_favorited;
                                                    move |_| {
                                                        favorite_error.set(None);
                                                        let client = client.clone();
                                                        let id = id.clone();
                                                        spawn(async move {
                                                            match client.set_agent_favorite(&id, next).await {
                                                                Ok(_) => agents.restart(),
                                                                Err(error) => favorite_error.set(Some(visible_error(&error))),
                                                            }
                                                        });
                                                    }
                                                },
                                                if agent.is_favorited { "Unstar" } else { "Star" }
                                                " "
                                                span { "{agent.favorite_count.unwrap_or(0)} Star" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    let has_agents = agents.state()() != UseResourceState::Pending
        && matches!(&*agents.read(), Some(Ok(items)) if !items.is_empty());
    rsx! {
        main { class: "agents-page",
            header {
                h1 { "My agents" }
                p { "Agents you've created." }
                if has_agents && can_write_agents(&access) {
                    Link { to: CREATE_PATH, "New agent" }
                }
            }
            if has_agents {
                label { r#for: "agent-search", "Search agents" }
                input {
                    id: "agent-search",
                    r#type: "search",
                    placeholder: "Search by name or description",
                    value: "{search}",
                    oninput: move |event| search.set(event.value()),
                }
            }
            {body}
            if let Some(message) = favorite_error() {
                ErrorRetry { message: format!("Failed to update favorite: {message}"), on_retry: move |_| agents.restart() }
            }
        }
    }
}

pub fn create_agent(client: BuilderClient, context: ScreenContext) -> Element {
    rsx! { CreateAgent { client, context } }
}

#[component]
fn CreateAgent(client: BuilderClient, context: ScreenContext) -> Element {
    let navigator = use_navigator();
    let access = context.access;
    let mut message = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let settings_access = access.clone();
    let settings_client = client.clone();
    let mut settings = use_resource(move || {
        let client = settings_client.clone();
        async move {
            let _ = settings_access;
            client.builder_settings().await
        }
    });
    let write_access = access.clone();
    use_effect(move || {
        if !can_write_agents(&write_access) {
            replace(&navigator, AGENTS_PATH);
        }
    });
    let submit_access = access.clone();
    let submit_settings = settings.clone();
    let submit = use_callback({
        let client = client.clone();
        let navigator = navigator.clone();
        move |()| {
            let text = message.peek().trim().to_owned();
            if text.is_empty()
                || *pending.peek()
                || matches!(&*submit_settings.read(), None | Some(Err(_)))
            {
                return;
            }
            let Some(settings) = submit_settings
                .read()
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .cloned()
            else {
                return;
            };
            let id = match new_id() {
                Ok(id) => id,
                Err(failure) => {
                    error.set(Some(visible_error(&failure)));
                    return;
                }
            };
            let input = create_input(id.clone(), &text, &settings, &submit_access);
            pending.set(true);
            error.set(None);
            let client = client.clone();
            let navigator = navigator.clone();
            spawn(async move {
                match client.create_agent(input).await {
                    Ok(_) => {
                        let path =
                            format!("{}?userMessage={}", agent_path(&id, "edit"), encode(&text));
                        navigate(&navigator, path);
                    }
                    Err(failure) => error.set(Some(format!(
                        "Failed to start a new agent: {}",
                        visible_error(&failure)
                    ))),
                }
                pending.set(false);
            });
        }
    });
    let settings_loading = matches!(&*settings.read(), None);
    let settings_failed = matches!(&*settings.read(), Some(Err(_)));
    rsx! {
        main { class: "create-agent-page",
            Link { to: AGENTS_PATH, aria_label: "Agents list", title: "Agents list", "data-testid": "agent-builder-back-to-list", "Back" }
            h1 { "What should we build today?" }
            if settings_failed {
                ErrorRetry { message: "Failed to load Agent Builder settings.".to_owned(), on_retry: move |_| settings.restart() }
            }
            if let Some(message) = error() {
                ErrorRetry { message, on_retry: move |_| submit.call(()) }
            }
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    submit.call(());
                },
                textarea {
                    id: "agent-starter-input",
                    "data-testid": "agent-builder-starter-input",
                    aria_label: "Describe the agent you want to build",
                    placeholder: "Describe the agent you want to build",
                    rows: 3,
                    disabled: pending() || settings_loading,
                    value: "{message}",
                    oninput: move |event| message.set(event.value()),
                    onkeydown: move |event: Event<KeyboardData>| {
                        if submit_key(&event.key().to_string(), event.modifiers().shift(), event.is_composing(), pending()) == SubmitKey::Submit {
                            event.prevent_default();
                            submit.call(());
                        }
                    },
                }
                button {
                    r#type: "submit",
                    title: "Start building",
                    "data-testid": "agent-builder-starter-submit",
                    disabled: pending() || settings_loading || settings_failed || message.read().trim().is_empty(),
                    if pending() { "Starting…" } else { "Start building" }
                }
            }
            div { class: "starter-examples", aria_label: "Examples",
                for (title, prompt) in EXAMPLES {
                    button {
                        key: "{title}",
                        r#type: "button",
                        disabled: pending(),
                        onclick: move |_| {
                            message.set(prompt.to_owned());
                            error.set(None);
                        },
                        "{title}"
                    }
                }
            }
        }
    }
}

pub fn edit_agent(client: BuilderClient, context: ScreenContext) -> Element {
    let key = context.id.clone().unwrap_or_default();
    rsx! {
        for id in [key] {
            EditAgent { key: "{id}", client: client.clone(), context: context.clone() }
        }
    }
}

#[component]
fn EditAgent(client: BuilderClient, context: ScreenContext) -> Element {
    let Some(id) = context.id.clone() else {
        return rsx! { RedirectToAgents {} };
    };
    let navigator = use_navigator();
    let access = context.access.clone();
    let starter = context.first("userMessage").map(str::to_owned);
    let load_id = id.clone();
    let load_client = client.clone();
    let mut loaded = use_resource(move || {
        let client = load_client.clone();
        let id = load_id.clone();
        async move { client.get_agent(&id).await }
    });
    let mut form = use_signal(AgentForm::default);
    let mut loaded_id = use_signal(|| None::<String>);
    let mut revision = use_signal(|| 0_u64);
    let mut save_state = use_signal(|| SaveState::Idle);
    let mut save_error = use_signal(|| None::<String>);
    let mut chat = use_signal(ChatState::default);
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut chat_retry = use_signal(|| 0_u64);
    let subscription_task = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<Task>)));
    let mut starter_pending = use_signal(|| {
        starter
            .clone()
            .is_some_and(|message| !message.trim().is_empty())
    });
    let mut delete_open = use_signal(|| false);
    let mut deleting = use_signal(|| false);
    let mut action_error = use_signal(|| None::<String>);
    let thread_id = format!("agent-builder-{id}");

    use_effect(move || {
        if let Some(Ok(Some(agent))) = &*loaded.read() {
            if loaded_id.peek().as_deref() != Some(agent.id.as_str()) {
                form.set(AgentForm::from_agent(agent));
                loaded_id.set(Some(agent.id.clone()));
                revision.set(0);
            }
        }
    });

    let autosave_client = client.clone();
    let autosave_id = id.clone();
    let autosave_project = client.project_id().to_owned();
    let pending_save = use_hook(|| Rc::new(RefCell::new(None::<(u64, UpdateAgentInput)>)));
    let autosave_pending = pending_save.clone();
    let selected_project = try_consume_context::<crate::screens::SelectedProject>();
    use_effect(move || {
        let current = revision();
        let ready = loaded_id();
        if current == 0 || ready.is_none() {
            return;
        }
        let input = form().update();
        let client = autosave_client.clone();
        let id = autosave_id.clone();
        let project_id = autosave_project.clone();
        let pending = autosave_pending.clone();
        *pending.borrow_mut() = Some((current, input.clone()));
        spawn(async move {
            save_state.set(SaveState::Saving);
            save_error.set(None);
            sleep_ms(AUTOSAVE_DELAY_MS).await;
            if *revision.peek() != current
                || !super::common::project_is_current(selected_project, &project_id)
            {
                return;
            }
            match client.update_agent(&id, input).await {
                Ok(_) if *revision.peek() == current => {
                    clear_pending(&pending, current);
                    save_state.set(SaveState::Saved);
                }
                Ok(_) => {}
                Err(error) if *revision.peek() == current => {
                    save_state.set(SaveState::Failed);
                    save_error.set(Some(visible_error(&error)));
                }
                Err(_) => {}
            }
        });
    });

    use_drop({
        let client = client.clone();
        let id = id.clone();
        let pending = pending_save.clone();
        move || {
            if let Some((_, input)) = pending.borrow_mut().take() {
                dioxus::core::spawn_forever(async move {
                    if let Err(error) = client.update_agent(&id, input).await {
                        tracing::warn!(?error, "Could not save agent edits on leave");
                    }
                });
            }
        }
    });

    let chat_client = client.clone();
    let chat_access = access.clone();
    let chat_agent = id.clone();
    let chat_project = client.project_id().to_owned();
    let subscription = subscription_task.clone();
    use_effect(move || {
        chat_retry();
        chat.write().subscribed = false;
        chat.write().error = None;
        let client = chat_client.clone();
        let access = chat_access.clone();
        let agent_id = chat_agent.clone();
        let project_id = chat_project.clone();
        if let Some(task) = subscription.borrow_mut().take() {
            task.cancel();
        }
        let task = spawn(async move {
            let event_project = project_id.clone();
            let input = subscribe_input(&access, &agent_id, true);
            let error = subscribe_stream(client, agent_id, input, move |event| {
                if !super::common::project_is_current(selected_project, &event_project) {
                    return;
                }
                if matches!(&event, super::StreamEvent::Data(_)) {
                    chat.write().subscribed = true;
                }
                apply_stream(&mut chat.write(), std::slice::from_ref(&event));
            })
            .await;
            if !super::common::project_is_current(selected_project, &project_id) {
                return;
            }
            chat.write().running = false;
            chat.write().subscribed = false;
            chat.write().error = Some(visible_error(&error));
        });
        subscription.borrow_mut().replace(task);
    });

    let send = use_callback({
        let client = client.clone();
        let access = access.clone();
        let id = id.clone();
        let thread_id = thread_id.clone();
        move |text: String| {
            let message = text.trim().to_owned();
            if send_blocked(&message, *sending.peek(), chat.peek().subscribed) {
                return;
            }
            sending.set(true);
            chat.write().error = None;
            chat.write()
                .messages
                .push(json!({"role": "user", "content": message.clone()}));
            let input = send_input(&access, &id, thread_id.clone(), message.clone());
            let client = client.clone();
            let mut failed_draft = draft;
            spawn(async move {
                let result = client.send_message("builder-agent", input).await;
                match result {
                    Ok(response) if response.accepted => {
                        chat.write().running = true;
                        if draft.peek().as_str() == message {
                            draft.set(String::new());
                        }
                    }
                    Ok(response) => {
                        chat.write().error =
                            Some(response.error.or(response.reason).unwrap_or_else(|| {
                                "The builder did not accept the message.".into()
                            }));
                        draft_restore(&mut chat.write(), &mut failed_draft.write(), message);
                    }
                    Err(error) => {
                        chat.write().error = Some(visible_error(&error));
                        draft_restore(&mut chat.write(), &mut failed_draft.write(), message);
                    }
                }
                sending.set(false);
            });
        }
    });

    use_effect(move || {
        let Some(message) = starter.clone() else {
            return;
        };
        if !starter_pending() || !chat().subscribed || sending() || !draft().is_empty() {
            return;
        }
        if !chat().messages.is_empty() {
            starter_pending.set(false);
            return;
        }
        starter_pending.set(false);
        send.call(message);
    });

    let save_pending = pending_save.clone();
    let delete_pending = save_pending.clone();
    let save = use_callback({
        let client = client.clone();
        let id = id.clone();
        move |()| {
            let input = form.peek().update();
            let current = *revision.peek();
            save_state.set(SaveState::Saving);
            save_error.set(None);
            let client = client.clone();
            let id = id.clone();
            let pending = save_pending.clone();
            *pending.borrow_mut() = Some((current, input.clone()));
            spawn(async move {
                match client.update_agent(&id, input).await {
                    Ok(_) => {
                        clear_pending(&pending, current);
                        save_state.set(SaveState::Saved);
                    }
                    Err(error) => {
                        save_state.set(SaveState::Failed);
                        save_error.set(Some(visible_error(&error)));
                    }
                }
            });
        }
    });

    let delete = use_callback({
        let client = client.clone();
        let id = id.clone();
        move |()| {
            if deleting() {
                return;
            }
            deleting.set(true);
            action_error.set(None);
            let client = client.clone();
            let id = id.clone();
            let navigator = navigator.clone();
            let pending = delete_pending.clone();
            spawn(async move {
                match client.delete_agent(&id).await {
                    Ok(_) => {
                        pending.borrow_mut().take();
                        delete_open.set(false);
                        navigate(&navigator, AGENTS_PATH.into());
                    }
                    Err(error) => {
                        action_error.set(Some(format!(
                            "Failed to delete agent: {}",
                            visible_error(&error)
                        )));
                    }
                }
                deleting.set(false);
            });
        }
    });

    let abort = use_callback({
        let client = client.clone();
        let access = access.clone();
        let id = id.clone();
        let thread_id = thread_id.clone();
        move |()| {
            let input = abort_input(&access, &id, thread_id.clone());
            let client = client.clone();
            chat.write().error = None;
            spawn(async move {
                match client.abort_thread("builder-agent", input).await {
                    Ok(response)
                        if response.aborted || response.reason.as_deref() == Some("finished") =>
                    {
                        chat.write().running = false
                    }
                    Ok(_) => {
                        chat.write().error = Some("The builder run could not be stopped.".into())
                    }
                    Err(error) if matches!(error.status, Some(404 | 501)) => {
                        chat.write().running = false
                    }
                    Err(error) => chat.write().error = Some(visible_error(&error)),
                }
            });
        }
    });

    if loaded.state()() == UseResourceState::Pending {
        return rsx! { main { Loading {} } };
    }
    let snapshot = loaded.read();
    match &*snapshot {
        None => return rsx! { main { Loading {} } },
        Some(Err(error)) => {
            return rsx! { main {
                ErrorRetry { message: format!("Failed to load agent: {}", visible_error(error)), on_retry: move |_| loaded.restart() }
            } };
        }
        Some(Ok(None)) => return rsx! { RedirectToAgents {} },
        Some(Ok(Some(agent))) => {
            let owner = agent
                .author_id
                .as_deref()
                .is_none_or(|author| access.user_id.as_deref() == Some(author));
            if !can_write_agents(&access) || !owner {
                return rsx! { RedirectTo { path: agent_path(&id, "view") } };
            }
        }
    }

    let current_form = form();
    let current_chat = chat();
    rsx! {
        main { class: "edit-agent-page",
            nav { aria_label: "Agent navigation",
                Link { to: AGENTS_PATH, "Agent list" }
                span { "{current_form.name}" }
                button {
                    r#type: "button",
                    aria_label: "Switch to View mode",
                    onclick: move |_| navigate(&navigator, agent_path(&id, "view")),
                    "View"
                }
            }
            section { class: "autosave", aria_live: "polite",
                match save_state() {
                    SaveState::Saving => rsx! { span { "data-testid": "agent-builder-autosave-saving", "Saving…" } },
                    SaveState::Saved => rsx! { span { "data-testid": "agent-builder-autosave-saved", "Saved" } },
                    SaveState::Failed => rsx! {
                        span { "data-testid": "agent-builder-autosave-error", "Failed to save" }
                        if let Some(message) = save_error() {
                            span { role: "alert", "{message}" }
                        }
                        button { r#type: "button", "data-testid": "agent-builder-autosave-retry", onclick: move |_| save.call(()), "Retry" }
                    },
                    SaveState::Idle => rsx! {},
                }
            }
            div { class: "agent-workspace",
                section { class: "builder-chat", aria_label: "Builder chat",
                    div { class: "chat-messages", aria_live: "polite",
                        for (index, message) in current_chat.messages.iter().enumerate() {
                            div { key: "{index}", class: "chat-message", "data-role": message_role(message), "{message_text(message)}" }
                        }
                    }
                    if let Some(message) = &current_chat.error {
                        if current_chat.subscribed {
                            ErrorRetry { message: message.clone(), on_retry: move |_| {
                                chat.write().error = None;
                                send.call(draft.peek().clone());
                            } }
                        } else {
                            div { "data-testid": STREAM_RETRY_TEST_ID,
                                ErrorRetry { message: message.clone(), on_retry: move |_| chat_retry += 1 }
                            }
                        }
                    }
                    form {
                        onsubmit: move |event: FormEvent| {
                            event.prevent_default();
                            let message = draft.peek().clone();
                            send.call(message);
                        },
                        textarea {
                            aria_label: "Tell the builder what to change",
                            placeholder: "Tell the builder what to change",
                            value: "{draft}",
                            oninput: move |event| draft.set(event.value()),
                            onkeydown: move |event: Event<KeyboardData>| {
                                if submit_key(&event.key().to_string(), event.modifiers().shift(), event.is_composing(), sending()) == SubmitKey::Submit {
                                    event.prevent_default();
                                    send.call(draft.peek().clone());
                                }
                            },
                        }
                        button { r#type: "submit", disabled: sending() || !current_chat.subscribed || draft.read().trim().is_empty(), "Send" }
                        if current_chat.running {
                            button { r#type: "button", onclick: move |_| abort.call(()), "Stop" }
                        }
                    }
                }
                section { class: "agent-profile", aria_label: "Agent profile",
                    label { r#for: "agent-name", "Agent name" }
                    input {
                        id: "agent-name",
                        aria_label: "Agent name",
                        placeholder: "Untitled agent",
                        value: "{current_form.name}",
                        oninput: move |event| {
                            form.write().name = event.value();
                            revision += 1;
                            save_state.set(SaveState::Idle);
                        },
                    }
                    label { r#for: "agent-description", "Description" }
                    textarea {
                        id: "agent-description",
                        aria_label: "Description",
                        placeholder: "What is this agent for?",
                        value: "{current_form.description}",
                        oninput: move |event| {
                            form.write().description = event.value();
                            revision += 1;
                            save_state.set(SaveState::Idle);
                        },
                    }
                    label { r#for: "agent-instructions", "Instructions" }
                    textarea {
                        id: "agent-instructions",
                        value: "{current_form.instructions}",
                        oninput: move |event| {
                            form.write().instructions = event.value();
                            revision += 1;
                            save_state.set(SaveState::Idle);
                        },
                    }
                    if access.auth_enabled {
                        label { r#for: "agent-visibility", "Visibility" }
                        select {
                            id: "agent-visibility",
                            value: "{current_form.visibility}",
                            onchange: move |event| {
                                form.write().visibility = event.value();
                                revision += 1;
                                save_state.set(SaveState::Idle);
                            },
                            option { value: "private", "Private" }
                            option { value: "public", "Public" }
                        }
                    }
                    button { r#type: "button", "data-testid": "agent-builder-delete-agent", onclick: move |_| delete_open.set(true), "Delete agent" }
                }
            }
            if delete_open() {
                crate::ui::Dialog {
                    title: "Delete agent?".to_owned(),
                    alert: true,
                    dismissible: !deleting(),
                    on_close: move |()| {
                        if !deleting() {
                            delete_open.set(false);
                            action_error.set(None);
                        }
                    },
                    div { "data-testid": "agent-builder-delete-agent-dialog",
                        p { "This permanently deletes \"{current_form.name}\" and removes its conversation history. This cannot be undone." }
                        if let Some(message) = action_error() {
                            ErrorRetry { message, on_retry: EventHandler::new(move |_| delete.call(())) }
                        }
                        button { r#type: "button", disabled: deleting(), onclick: move |_| { if !deleting() { delete_open.set(false); action_error.set(None); } }, "Cancel" }
                        button {
                            r#type: "button",
                            "data-testid": "agent-builder-delete-agent-confirm",
                            disabled: deleting(),
                            onclick: move |_| delete.call(()),
                            if deleting() { "Deleting…" } else { "Delete" }
                        }
                    }
                }
            }
        }
    }
}

pub fn view_agent(client: BuilderClient, context: ScreenContext) -> Element {
    let key = context.id.clone().unwrap_or_default();
    rsx! {
        for id in [key] {
            ViewAgent { key: "{id}", client: client.clone(), context: context.clone() }
        }
    }
}

#[component]
fn ViewAgent(client: BuilderClient, context: ScreenContext) -> Element {
    let Some(id) = context.id.clone() else {
        return rsx! { RedirectToAgents {} };
    };
    let navigator = use_navigator();
    let access = context.access.clone();
    let load_id = id.clone();
    let load_client = client.clone();
    let mut loaded = use_resource(move || {
        let client = load_client.clone();
        let id = load_id.clone();
        async move { client.get_agent(&id).await }
    });
    let mut chat = use_signal(ChatState::default);
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    let mut chat_retry = use_signal(|| 0_u64);
    let subscription_task = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(None::<Task>)));
    let thread_id = thread_id_for(&access, &id);

    let chat_client = client.clone();
    let chat_access = access.clone();
    let chat_agent = id.clone();
    let chat_project = client.project_id().to_owned();
    let selected_project = try_consume_context::<crate::screens::SelectedProject>();
    let subscription = subscription_task.clone();
    use_effect(move || {
        chat_retry();
        chat.write().subscribed = false;
        chat.write().error = None;
        let client = chat_client.clone();
        let access = chat_access.clone();
        let agent_id = chat_agent.clone();
        let project_id = chat_project.clone();
        if let Some(task) = subscription.borrow_mut().take() {
            task.cancel();
        }
        let task = spawn(async move {
            let event_project = project_id.clone();
            let input = subscribe_input(&access, &agent_id, false);
            let error = subscribe_stream(client, agent_id, input, move |event| {
                if !super::common::project_is_current(selected_project, &event_project) {
                    return;
                }
                if matches!(&event, super::StreamEvent::Data(_)) {
                    chat.write().subscribed = true;
                }
                apply_stream(&mut chat.write(), std::slice::from_ref(&event));
            })
            .await;
            if !super::common::project_is_current(selected_project, &project_id) {
                return;
            }
            chat.write().running = false;
            chat.write().subscribed = false;
            chat.write().error = Some(visible_error(&error));
        });
        subscription.borrow_mut().replace(task);
    });

    let send =
        use_callback({
            let client = client.clone();
            let access = access.clone();
            let id = id.clone();
            let thread_id = thread_id.clone();
            move |()| {
                let message = draft.peek().trim().to_owned();
                if send_blocked(&message, *sending.peek(), chat.peek().subscribed) {
                    return;
                }
                sending.set(true);
                chat.write().error = None;
                chat.write()
                    .messages
                    .push(json!({"role": "user", "content": message.clone()}));
                let input = send_input(&access, &id, thread_id.clone(), message.clone());
                let client = client.clone();
                let agent_id = id.clone();
                spawn(async move {
                    match client.send_message(&agent_id, input).await {
                        Ok(response) if response.accepted => {
                            chat.write().running = true;
                            if draft.peek().as_str() == message {
                                draft.set(String::new());
                            }
                        }
                        Ok(response) => {
                            chat.write().error =
                                Some(response.error.or(response.reason).unwrap_or_else(|| {
                                    "The agent did not accept the message.".into()
                                }));
                            draft_restore(&mut chat.write(), &mut draft.write(), message);
                        }
                        Err(error) => {
                            chat.write().error = Some(visible_error(&error));
                            draft_restore(&mut chat.write(), &mut draft.write(), message);
                        }
                    }
                    sending.set(false);
                });
            }
        });

    let abort = use_callback({
        let client = client.clone();
        let access = access.clone();
        let id = id.clone();
        let thread_id = thread_id.clone();
        move |()| {
            let input = abort_input(&access, &id, thread_id.clone());
            let client = client.clone();
            let agent_id = id.clone();
            chat.write().error = None;
            spawn(async move {
                match client.abort_thread(&agent_id, input).await {
                    Ok(response)
                        if response.aborted || response.reason.as_deref() == Some("finished") =>
                    {
                        chat.write().running = false
                    }
                    Ok(_) => {
                        chat.write().error = Some("The agent run could not be stopped.".into())
                    }
                    Err(error) if matches!(error.status, Some(404 | 501)) => {
                        chat.write().running = false
                    }
                    Err(error) => chat.write().error = Some(visible_error(&error)),
                }
            });
        }
    });

    if loaded.state()() == UseResourceState::Pending {
        return rsx! { main { Loading {} } };
    }

    let agent = match &*loaded.read() {
        None => return rsx! { main { Loading {} } },
        Some(Err(error)) => {
            return rsx! { main {
                ErrorRetry { message: format!("Failed to load agent: {}", visible_error(error)), on_retry: move |_| loaded.restart() }
            } };
        }
        Some(Ok(None)) => return rsx! { RedirectToAgents {} },
        Some(Ok(Some(agent))) => agent.clone(),
    };
    let owner = agent
        .author_id
        .as_deref()
        .is_none_or(|author| access.user_id.as_deref() == Some(author));
    let current_chat = chat();
    rsx! {
        main { class: "view-agent-page",
            nav { aria_label: "Agent navigation",
                Link { to: AGENTS_PATH, "Agent list" }
                span { "{agent.display_name()}" }
                if can_write_agents(&access) && owner {
                    button {
                        r#type: "button",
                        aria_label: "Switch to Edit mode",
                        onclick: move |_| navigate(&navigator, agent_path(&id, "edit")),
                        "Edit"
                    }
                }
            }
            h1 { "{agent.display_name()}" }
            p { "{agent_description(&agent)}" }
            section { class: "agent-chat", aria_label: "Agent chat",
                div { class: "chat-messages", aria_live: "polite",
                    for (index, message) in current_chat.messages.iter().enumerate() {
                        div { key: "{index}", class: "chat-message", "data-role": message_role(message), "{message_text(message)}" }
                    }
                }
                if let Some(message) = &current_chat.error {
                    if current_chat.subscribed {
                        ErrorRetry { message: message.clone(), on_retry: move |_| {
                            chat.write().error = None;
                            send.call(());
                        } }
                    } else {
                        div { "data-testid": STREAM_RETRY_TEST_ID,
                            ErrorRetry { message: message.clone(), on_retry: move |_| chat_retry += 1 }
                        }
                    }
                }
                form {
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        send.call(());
                    },
                    textarea {
                        aria_label: "Message your agent",
                        placeholder: "Message your agent",
                        value: "{draft}",
                        oninput: move |event| draft.set(event.value()),
                        onkeydown: move |event: Event<KeyboardData>| {
                            if submit_key(&event.key().to_string(), event.modifiers().shift(), event.is_composing(), sending()) == SubmitKey::Submit {
                                event.prevent_default();
                                send.call(());
                            }
                        },
                    }
                    button { r#type: "submit", disabled: sending() || !current_chat.subscribed || draft.read().trim().is_empty(), "Send" }
                    if current_chat.running {
                        button { r#type: "button", onclick: move |_| abort.call(()), "Stop" }
                    }
                }
            }
        }
    }
}

#[component]
fn RedirectToAgents() -> Element {
    rsx! { RedirectTo { path: AGENTS_PATH } }
}

#[component]
fn RedirectTo(path: String) -> Element {
    let navigator = use_navigator();
    use_effect(move || replace(&navigator, &path));
    rsx! { p { role: "status", "Opening Agent Builder…" } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, description: &str) -> StoredAgent {
        StoredAgent {
            name: Some(name.into()),
            description: Some(description.into()),
            ..Default::default()
        }
    }

    #[test]
    fn filtering_matches_name_or_description_without_case() {
        let agents = vec![
            agent("Support triage", "Email routing"),
            agent("Standup", "Slack summaries"),
        ];
        assert_eq!(filtered_agents(&agents, "TRIAGE").len(), 1);
        assert_eq!(filtered_agents(&agents, "slack").len(), 1);
        assert!(filtered_agents(&agents, "missing").is_empty());
        assert_eq!(filtered_agents(&agents, "  ").len(), 2);
    }

    #[test]
    fn create_payload_preserves_prompt_and_auth_schema() {
        let settings = BuilderSettings {
            model_policy: Some(
                json!({"active": true, "default": {"provider": "openai", "modelId": "gpt-test"}}),
            ),
            ..Default::default()
        };
        let access = AccessContext {
            auth_enabled: true,
            ..Default::default()
        };
        let input = create_input("agent/1".into(), "Build a helper", &settings, &access);
        let body = serde_json::to_value(input).unwrap();
        assert_eq!(body["id"], "agent/1");
        assert_eq!(body["name"], "Build a helper");
        assert_eq!(body["instructions"], "");
        assert_eq!(
            body["model"],
            json!({"provider": "openai", "name": "gpt-test"})
        );
        assert_eq!(body["requestContextSchema"]["required"], json!(["user"]));
        assert!(body["tools"].as_object().unwrap().is_empty());
    }

    #[test]
    fn inactive_model_policy_uses_fallback() {
        let settings = BuilderSettings {
            model_policy: Some(
                json!({"active": false, "default": {"provider": "openai", "modelId": "blocked"}}),
            ),
            ..Default::default()
        };
        assert_eq!(
            starter_model(&settings),
            json!({"provider": "google", "name": "gemini-2.5-flash"})
        );
    }

    #[test]
    fn enter_submits_but_shift_enter_and_composition_do_not() {
        assert_eq!(submit_key("Enter", false, false, false), SubmitKey::Submit);
        assert_eq!(submit_key("Enter", true, false, false), SubmitKey::Newline);
        assert_eq!(submit_key("Enter", false, true, false), SubmitKey::Ignored);
        assert_eq!(submit_key("Enter", false, false, true), SubmitKey::Ignored);
        assert_eq!(submit_key("a", false, false, false), SubmitKey::Ignored);
    }

    #[test]
    fn autosave_payload_contains_all_form_fields() {
        let form = AgentForm {
            name: "Helper".into(),
            description: "Helps".into(),
            instructions: "Be useful".into(),
            visibility: "public".into(),
        };
        let body = serde_json::to_value(form.update()).unwrap();
        assert_eq!(body["name"], "Helper");
        assert_eq!(body["description"], "Helps");
        assert_eq!(body["instructions"], "Be useful");
        assert_eq!(body["visibility"], "public");
        assert_eq!(body["autoPublish"], true);
        assert!(body.get("model").is_none());
    }

    #[test]
    fn blank_client_errors_have_visible_fallback() {
        assert_eq!(
            visible_error(&ClientError::new(Some(500), " ")),
            "Something went wrong. Please try again."
        );
        assert_eq!(visible_error(&ClientError::new(None, "offline")), "offline");
    }

    #[test]
    fn chat_payloads_use_builder_thread_and_resource() {
        let access = AccessContext {
            user_id: Some("user-1".into()),
            ..Default::default()
        };
        let subscribe = subscribe_input(&access, "agent-1", true);
        assert_eq!(subscribe.thread_id, "agent-builder-agent-1");
        assert_eq!(subscribe.resource_id, "user-1");
        assert!(subscribe.with_run_status);
        assert!(subscribe.with_initial_history);
        let send = send_input(&access, "agent-1", subscribe.thread_id, "hello".into());
        let body = serde_json::to_value(send).unwrap();
        assert_eq!(body["message"], "hello");
        assert_eq!(body["threadId"], "agent-builder-agent-1");
        assert!(body["ifIdle"]["streamOptions"]["requestContext"].is_object());
    }

    #[test]
    fn failed_send_preserves_the_composed_message() {
        let mut chat = ChatState {
            messages: vec![json!({"role": "user", "content": "Retain this prompt"})],
            ..Default::default()
        };
        let mut draft = String::new();
        draft_restore(&mut chat, &mut draft, "Retain this prompt".into());
        assert!(chat.messages.is_empty());
        assert_eq!(draft, "Retain this prompt");
        chat.messages
            .push(json!({"role": "user", "content": "Retain this prompt"}));
        draft_restore(&mut chat, &mut draft, "Retain this prompt".into());
        assert_eq!(draft, "Retain this prompt");
        assert!(chat.messages.is_empty());
    }

    #[test]
    fn stream_history_and_text_update_chat() {
        let mut chat = ChatState::default();
        apply_stream(
            &mut chat,
            &[StreamEvent::Data(json!({
                "type": "thread-history",
                "payload": {"messages": [{"role": "user", "content": "hello"}], "hasMore": false}
            }))],
        );
        apply_stream(
            &mut chat,
            &[
                StreamEvent::Data(json!({
                    "type": "text-delta",
                    "payload": {"id": "assistant-1", "text": "Hi"}
                })),
                StreamEvent::Data(json!({
                    "type": "text-delta",
                    "payload": {"id": "assistant-1", "text": " there"}
                })),
                StreamEvent::Data(json!({"type": "finish"})),
            ],
        );
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(message_text(&chat.messages[1]), "Hi there");
        assert_eq!(chat.messages[1]["id"], "assistant-1");
        assert!(!chat.running);
    }

    #[test]
    fn reconnect_history_replaces_a_partial_answer_before_live_text_resumes() {
        use std::sync::Arc;

        use super::super::api::test_support::{
            ScriptedTransport, Session, block_on, subscribe_input,
        };

        let transport = Arc::new(ScriptedTransport::new([
            Session::EventsError(
                vec![
                    StreamEvent::Data(json!({
                        "type": "thread-history",
                        "payload": {"messages": [{"role": "user", "content": "hello"}]}
                    })),
                    StreamEvent::Data(json!({
                        "type": "text-delta",
                        "payload": {"id": "assistant-1", "text": "Hi"}
                    })),
                ],
                ClientError::new(None, "dropped"),
            ),
            Session::EventsError(
                vec![
                    StreamEvent::Data(json!({
                        "type": "thread-history",
                        "payload": {"messages": [
                            {"role": "user", "content": "hello"},
                            {"role": "assistant", "content": "Hi there", "id": "assistant-1"}
                        ]}
                    })),
                    StreamEvent::Data(json!({
                        "type": "text-delta",
                        "payload": {"id": "assistant-1", "text": "!"}
                    })),
                    StreamEvent::Data(json!({"type": "finish"})),
                ],
                ClientError::new(Some(400), "stop"),
            ),
        ]));
        let mut chat = ChatState::default();
        let error = block_on(subscribe_stream(
            BuilderClient::new(transport.clone(), "project-1"),
            "agent-1".into(),
            subscribe_input(),
            |event| apply_stream(&mut chat, std::slice::from_ref(&event)),
        ));
        assert_eq!(error.status, Some(400));
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(message_text(&chat.messages[1]), "Hi there!");
        assert!(!chat.running);
        assert_eq!(transport.requests.lock().unwrap().len(), 2);
    }

    #[test]
    fn history_marks_an_active_run_and_terminal_status_finishes_it() {
        let mut chat = ChatState::default();
        chat.subscribed = true;
        apply_stream(
            &mut chat,
            &[StreamEvent::Data(json!({
                "type": "thread-history",
                "payload": {"messages": [], "activeRunId": "run-1"}
            }))],
        );
        assert!(chat.running);
        apply_stream(
            &mut chat,
            &[StreamEvent::Data(json!({
                "type": "thread-run-status",
                "payload": {"status": "suspended"}
            }))],
        );
        assert!(chat.running);
        for status in ["success", "failed", "aborted", "interrupted"] {
            apply_stream(
                &mut chat,
                &[StreamEvent::Data(json!({
                    "type": "thread-run-status",
                    "payload": {"status": status}
                }))],
            );
            assert!(!chat.running, "{status} must stop the run indicator");
        }
    }
}
