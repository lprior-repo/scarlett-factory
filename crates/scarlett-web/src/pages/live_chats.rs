pub(crate) mod client;
pub(super) mod index;
mod live_browser;
pub(crate) mod stream;
#[cfg(test)]
mod tests;

const CSS: &str = include_str!("live_chats.css");

use dioxus::prelude::*;
use serde_json::json;

use client::{Agent, Message, Thread};
use stream::StreamUpdate;
use crate::agent_approvals::{AgentApprovals, ApprovalQueue, ApprovalScope, use_approval_queue};

use crate::{playground::{AgentTab, ConversationTab}, routes::Route};

const MAX_PROMPT_CHARS: usize = 32_000;
const MAX_TITLE_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq)]
struct Loaded {
    resource_id: String,
    thread: Thread,
    agent: Agent,
    messages: Vec<Message>,
}

#[derive(Clone, Debug, PartialEq)]
enum Load {
    New {
        resource_id: String,
        agents: Vec<Agent>,
    },
    Detail(Loaded),
}

async fn load(project: String, chat_id: Option<String>, entry: Option<AgentEntry>) -> Result<Load, String> {
    let Some(chat_id) = chat_id else {
        let agents = match &entry {
            Some(entry) => vec![client::agent(&project, &entry.agent_id).await?],
            None => client::agents(&project).await?,
        };
        return Ok(Load::New { resource_id: project, agents });
    };
    let thread = client::load_thread(&project, &chat_id).await?;
    let resource_id = thread.resource_id.clone();
    let agent_id = conversation_agent(&thread, entry.as_ref())?;
    let agent = client::agent(&project, agent_id).await?;
    let messages = client::load_messages(&project, &chat_id, agent_id).await?;
    Ok(Load::Detail(Loaded {
        resource_id,
        thread,
        agent,
        messages,
    }))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AgentEntry {
    pub(crate) agent_id: String,
    pub(crate) tab: ConversationTab,
}

impl AgentEntry {
    fn new_route(&self, project_id: String) -> Route {
        Route::AgentPage {
            agent_id: self.agent_id.clone(),
            tab: match self.tab {
                ConversationTab::Session => AgentTab::Session,
                ConversationTab::Chat => AgentTab::Chat,
                ConversationTab::Threads => AgentTab::Threads,
            },
            project: Some(project_id),
        }
    }

    fn thread_route(&self, project_id: String, thread_id: String) -> Route {
        Route::AgentConversation {
            agent_id: self.agent_id.clone(),
            tab: self.tab,
            thread_id,
            project: Some(project_id),
        }
    }
}

fn conversation_agent<'a>(thread: &'a Thread, entry: Option<&AgentEntry>) -> Result<&'a str, String> {
    match (thread.agent_id(), entry) {
        (Some(id), None) => Ok(id),
        (Some(id), Some(entry)) if entry.agent_id == id => Ok(id),
        (_, Some(_)) => Err("This conversation does not belong to the selected agent.".into()),
        (None, None) => Err("This memory thread is not a live chat.".into()),
    }
}

#[component]
pub(crate) fn Chat(project_id: String, chat_id: Option<String>, entry: Option<AgentEntry>) -> Element {
    let mut revision = use_signal(|| 0_u64);
    let request_project = project_id.clone();
    let request_chat = chat_id.clone();
    let request_entry = entry.clone();
    let request_revision = revision();
    let loaded = use_resource(use_reactive!(|(request_project, request_chat, request_entry, request_revision)| {
        let _ = request_revision;
        async move { load(request_project, request_chat, request_entry).await }
    }));
    let snapshot = loaded.read();
    let new_route = entry.as_ref().map_or_else(
        || Route::ChatsNew { project_id: project_id.clone() },
        |entry| entry.new_route(project_id.clone()),
    );

    rsx! {
        style { {CSS} }
        section { class: "live-chats", aria_label: "Chats",
            match &*snapshot {
                None => rsx! { p { role: "status", "Loading chat…" } },
                Some(Err(message)) => rsx! {
                    div {
                        p { role: "alert", "{message}" }
                        button {
                            r#type: "button",
                            onclick: move |_| revision += 1,
                            "Try again"
                        }
                    }
                },
                Some(Ok(Load::New { resource_id, agents })) => rsx! {
                    NewChat {
                        key: "{project_id}",
                        project_id: project_id.clone(),
                        resource_id: resource_id.clone(),
                        agents: agents.clone(),
                        entry: entry.clone(),
                        on_retry: move |_| revision += 1,
                    }
                },
                Some(Ok(Load::Detail(loaded))) => rsx! {
                    Conversation {
                        key: "{project_id}/{loaded.thread.id}",
                        project_id: project_id.clone(),
                        loaded: loaded.clone(),
                        new_route: new_route.clone(),
                    }
                },
            }
        }
    }
}

#[component]
fn NewChat(project_id: String, resource_id: String, agents: Vec<Agent>, entry: Option<AgentEntry>, on_retry: EventHandler<()>) -> Element {
    let mut selected = use_signal(String::new);
    let mut title = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let navigator = use_navigator();
    let selected_id = if agents.iter().any(|agent| agent.id == selected()) {
        selected()
    } else {
        agents.first().map(|agent| agent.id.clone()).unwrap_or_default()
    };
    let selected_description = agents
        .iter()
        .find(|agent| agent.id == selected_id)
        .map(|agent| agent.description.clone());
    let submit_agents = agents.clone();
    let selected_agent = entry.as_ref().and_then(|entry| agents.iter().find(|agent| agent.id == entry.agent_id));
    let title_label = match entry.as_ref().map(|entry| entry.tab) {
        Some(ConversationTab::Session) => "New session",
        _ => "New chat",
    };

    rsx! {
        div { class: "live-chat-new",
            h1 { "{title_label}" }
            if let Some(agent) = selected_agent {
                p { "Start a persistent conversation with {agent.name}." }
            } else {
                p { "Choose an agent for one persistent conversation." }
            }
            if agents.is_empty() {
                p { role: "alert", "No agents are available in this project." }
                button { r#type: "button", onclick: move |_| on_retry.call(()), "Refresh agents" }
            } else {
                form {
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        let submitted_agent_id = if submit_agents.iter().any(|agent| agent.id == selected()) {
                            selected()
                        } else {
                            submit_agents.first().map(|agent| agent.id.clone()).unwrap_or_default()
                        };
                        if busy() || submitted_agent_id.is_empty() {
                            return;
                        }
                        let title = title.peek().trim().to_owned();
                        if title.chars().count() > MAX_TITLE_CHARS
                            || title.chars().any(char::is_control)
                        {
                            error.set(Some(format!(
                                "Title must be at most {MAX_TITLE_CHARS} characters with no control characters."
                            )));
                            return;
                        }
                        let project = project_id.clone();
                        let resource = resource_id.clone();
                        let agent_id = submitted_agent_id;
                        let entry = entry.clone();
                        busy.set(true);
                        error.set(None);
                        spawn(async move {
                            let result = match client::agent(&project, &agent_id).await {
                                Ok(agent) if agent.read_only() => Err(
                                    "This agent has read-only memory. Choose a writable agent for a persistent chat.".to_owned(),
                                ),
                                Ok(_) => client::create_thread(&project, &agent_id, &resource, &title).await,
                                Err(message) => Err(message),
                            };
                            match result {
                                Ok(thread) => {
                                    let target = match entry {
                                        Some(entry) => entry.thread_route(project, thread.id),
                                        None => Route::ChatsDetail { project_id: project, chat_id: thread.id },
                                    };
                                    let _ = navigator.push(target);
                                }
                                Err(message) => {
                                    busy.set(false);
                                    error.set(Some(message));
                                }
                            }
                        });
                    },
                    label { r#for: "live-chat-agent", "Agent" }
                    select {
                        id: "live-chat-agent",
                        value: "{selected_id}",
                        onchange: move |event| selected.set(event.value()),
                        for agent in agents.iter() {
                            option { key: "{agent.id}", value: "{agent.id}", "{agent.name}" }
                        }
                    }
                    if let Some(description) = selected_description {
                        p { "{description}" }
                    }
                    label { r#for: "live-chat-title", "Title (optional)" }
                    input {
                        id: "live-chat-title",
                        r#type: "text",
                        maxlength: MAX_TITLE_CHARS,
                        value: "{title}",
                        oninput: move |event| title.set(event.value()),
                    }
                    if let Some(message) = error() {
                        p { role: "alert", "{message}" }
                    }
                    button { r#type: "submit", disabled: busy(), if title_label == "New session" { "Create session" } else { "Create chat" } }
                }
            }
        }
    }
}

fn put<T: 'static>(signal: Signal<T>, value: T) {
    *signal.write_unchecked() = value;
}

fn edit<T: 'static>(signal: Signal<T>, change: impl FnOnce(&mut T)) {
    change(&mut *signal.write_unchecked());
}

#[derive(Clone, Copy)]
struct ConversationState {
    messages: Signal<Vec<Message>>,
    pending_user: Signal<Option<Message>>,
    draft: Signal<String>,
    reply: Signal<Option<String>>,
    run_id: Signal<Option<String>>,
    busy: Signal<bool>,
    error: Signal<Option<String>>,
    approvals: ApprovalQueue,
    generation: Signal<u64>,
}

impl ConversationState {
    fn current(self, generation: u64) -> bool {
        *self.generation.peek() == generation
    }

    fn next_generation(self) -> u64 {
        let generation = (*self.generation.peek()).wrapping_add(1);
        put(self.generation, generation);
        generation
    }

    fn clear_turn(self) {
        put(self.pending_user, None);
        put(self.reply, None);
        put(self.run_id, None);
        put(self.busy, false);
    }
}

#[component]
fn Conversation(project_id: String, loaded: Loaded, new_route: Route) -> Element {
    let state = ConversationState {
        messages: use_signal(|| loaded.messages.clone()),
        pending_user: use_signal(|| None),
        draft: use_signal(String::new),
        reply: use_signal(|| None),
        run_id: use_signal(|| None),
        busy: use_signal(|| false),
        error: use_signal(|| None),
        approvals: use_approval_queue(),
        generation: use_signal(|| 0_u64),
    };
    let messages = state.messages.read().clone();
    let title = loaded.thread.title().to_owned();
    let reload_project = project_id.clone();
    let reload_loaded = loaded.clone();
    let submit_project = project_id.clone();
    let submit_loaded = loaded.clone();
    let abort_project = project_id.clone();
    let abort_loaded = loaded.clone();
    let reply_project = project_id.clone();
    let reply_loaded = loaded.clone();
    let scope = ApprovalScope {
        project: Some(project_id.clone()), agent: loaded.agent.id.clone(),
        thread: Some((loaded.thread.id.clone(), loaded.resource_id.clone())),
    };

    rsx! {
        div { class: "live-chat-detail",
            header {
                h1 { "{title}" }
                p { "Agent: {loaded.agent.name}" }
                if loaded.agent.read_only() {
                    p { role: "status", "Read-only memory: turns are not saved or included in later history." }
                }
                Link { to: new_route, "New conversation" }
                if let Some(run_id) = state.run_id.read().clone() {
                    Link {
                        to: Route::RunDetail { project_id: project_id.clone(), run_id, query: String::new() },
                        "View run"
                    }
                }
                button {
                    r#type: "button",
                    disabled: *state.busy.read() || state.approvals.is_busy(),
                    onclick: move |_| {
                        if *state.busy.peek() || state.approvals.is_busy() { return; }
                        state.approvals.refresh();
                        let generation = state.next_generation();
                        state.clear_turn();
                        put(state.busy, true);
                        put(state.error, None);
                        spawn(reload(state, reload_project.clone(), reload_loaded.clone(), generation, None));
                    },
                    "Reload"
                }
            }
            live_browser::BrowserPanel {
                key: "{project_id}/{loaded.agent.id}/{loaded.thread.id}",
                project_id: project_id.clone(),
                agent_id: loaded.agent.id.clone(),
                thread_id: loaded.thread.id.clone(),
            }
            div { class: "live-chat-transcript", aria_label: "Conversation messages", aria_live: "polite",
                if messages.is_empty() && state.pending_user.read().is_none() {
                    p { "No messages yet. Describe what changed, what is blocked, or what needs input." }
                }
                for message in messages.iter() {
                    article { key: "{message.id}", class: "live-chat-message",
                        h2 { "{message_role(&message.role)}" }
                        p { style: "white-space: pre-wrap", "{message.text()}" }
                    }
                }
                if let Some(message) = state.pending_user.read().as_ref() {
                    article { key: "{message.id}", class: "live-chat-message",
                        h2 { "You" }
                        p { style: "white-space: pre-wrap", "{message.text()}" }
                    }
                }
                if let Some(reply) = state.reply.read().as_ref() {
                    article { class: "live-chat-message",
                        h2 { "{loaded.agent.name}" }
                        p { style: "white-space: pre-wrap", "{reply}" }
                    }
                }
            }
            if let Some(message) = state.error.read().as_ref() {
                p { role: "alert", "{message}" }
            }
            AgentApprovals {
                scope, agent_name: loaded.agent.name.clone(), queue: state.approvals,
                run_busy: *state.busy.read(),
                on_reply: move |(mut text, finished): (String, bool)| {
                    if !finished {
                        edit(state.reply, |reply| reply.get_or_insert_with(String::new).push_str(&text));
                        return;
                    }
                    let generation = state.next_generation();
                    put(state.busy, true);
                    if let Some(prior) = state.reply.peek().as_ref().filter(|text| !text.is_empty()) {
                        text.insert_str(0, prior);
                    }
                    spawn(complete_reply(state, reply_project.clone(), reply_loaded.clone(), generation, text));
                },
            }
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if *state.busy.peek() || state.approvals.is_blocked() {
                        return;
                    }
                    let prompt = state.draft.peek().trim().to_owned();
                    if prompt.is_empty() {
                        put(state.error, Some("Enter a message before sending.".into()));
                        return;
                    }
                    if prompt.chars().count() > MAX_PROMPT_CHARS {
                        put(state.error, Some(format!(
                            "Message must be at most {MAX_PROMPT_CHARS} characters."
                        )));
                        return;
                    }
                    let generation = state.next_generation();
                    let prior = state.messages.peek().clone();
                    put(state.busy, true);
                    put(state.error, None);
                    put(state.reply, Some(String::new()));
                    put(state.run_id, None);
                    put(state.pending_user, Some(local_message(generation, "user", &prompt)));
                    spawn(submit(
                        state,
                        submit_project.clone(),
                        submit_loaded.clone(),
                        prior,
                        prompt,
                        generation,
                    ));
                },
                label { r#for: "live-chat-prompt", "Message" }
                textarea {
                    id: "live-chat-prompt",
                    rows: 5,
                    maxlength: MAX_PROMPT_CHARS,
                    disabled: *state.busy.read() || state.approvals.is_blocked(),
                    value: "{state.draft}",
                    oninput: move |event| put(state.draft, event.value()),
                }
                button {
                    r#type: "submit",
                    disabled: *state.busy.read() || state.approvals.is_blocked() || state.draft.read().trim().is_empty(),
                    if *state.busy.read() { "Sending…" } else { "Send" }
                }
                if *state.busy.read() {
                    button {
                        r#type: "button",
                        onclick: move |_| {
                            spawn(abort_turn(state, abort_project.clone(), abort_loaded.clone()));
                        },
                        "Abort"
                    }
                }
            }
        }
    }
}

fn message_role(role: &str) -> &str {
    match role {
        "user" => "You",
        "assistant" => "Agent",
        other => other,
    }
}

fn local_message(generation: u64, role: &str, text: &str) -> Message {
    Message {
        id: format!("local-{generation}-{role}"),
        role: role.into(),
        content: client::stored_content(text),
        created_at: None,
    }
}

async fn complete_reply(state: ConversationState, project: String, loaded: Loaded, generation: u64, text: String) {
    if loaded.agent.id == "code-agent" {
        put(state.draft, String::new());
        reload(state, project, loaded, generation, None).await;
        return;
    }
    if loaded.agent.read_only() {
        if let Some(message) = state.pending_user.peek().clone() {
            edit(state.messages, |messages| messages.push(message));
        }
        edit(state.messages, |messages| messages.push(local_message(generation, "assistant", &text)));
        put(state.draft, String::new());
        state.clear_turn();
        return;
    }
    let result = client::save_message(&project, &loaded.agent.id, &loaded.thread.id, &loaded.resource_id, "assistant", &text).await;
    if !state.current(generation) { return; }
    state.clear_turn();
    match result {
        Ok(message) => {
            edit(state.messages, |messages| messages.push(message));
            put(state.draft, String::new());
        }
        Err(message) => put(state.error, Some(format!("The agent replied, but the reply could not be saved: {message}. Reload before retrying."))),
    }
}


async fn reload(
    state: ConversationState,
    project: String,
    loaded: Loaded,
    generation: u64,
    error: Option<String>,
) {
    let result = client::load_messages(&project, &loaded.thread.id, &loaded.agent.id)
    .await;
    if !state.current(generation) {
        return;
    }
    match result {
        Ok(messages) => {
            put(state.messages, messages);
            state.clear_turn();
            put(state.error, error);
        }
        Err(message) => {
            let pending = state.pending_user.peek().clone();
            let reply = state.reply.peek().clone().filter(|reply| !reply.is_empty());
            state.clear_turn();
            if let Some(message) = pending {
                edit(state.messages, |messages| messages.push(message));
            }
            if let Some(reply) = reply {
                edit(state.messages, |messages| {
                    messages.push(local_message(generation, "assistant", &reply));
                });
            }
            put(state.error, Some(match error {
                Some(error) => format!("{error} The chat history could not be reloaded: {message}"),
                None => format!("Could not reload the chat: {message}"),
            }));
        }
    }
}

async fn submit(
    state: ConversationState,
    project: String,
    loaded: Loaded,
    prior: Vec<Message>,
    prompt: String,
    generation: u64,
) {
    let code_agent = loaded.agent.id == "code-agent";
    let read_only = loaded.agent.read_only();
    let server_history = code_agent || read_only;
    let mut history = prior;

    if !server_history {
        match client::save_message(
            &project,
            &loaded.agent.id,
            &loaded.thread.id,
            &loaded.resource_id,
            "user",
            &prompt,
        )
        .await
        {
            Ok(message) if state.current(generation) => {
                put(state.pending_user, None);
                edit(state.messages, |messages| messages.push(message.clone()));
                history.push(message);
            }
            Ok(_) => return,
            Err(message) if state.current(generation) => {
                if let Some(message) = state.pending_user.peek().clone() {
                    edit(state.messages, |messages| messages.push(message));
                }
                state.clear_turn();
                put(state.error, Some(format!(
                    "Could not save the user message: {message}. The unsent message is shown locally; reload before retrying."
                )));
                return;
            }
            Err(_) => return,
        }
    }

    let history = if server_history {
        client::history(&[], Some(("user", &prompt)))
    } else {
        client::history(&history, None)
    };
    let body = client::turn_body(history, &loaded.resource_id, &loaded.thread.id);
    let update_state = state;
    let result = stream::send(&project, &loaded.agent.id, &body, move |update| {
        if !update_state.current(generation) {
            return;
        }
        match update {
            StreamUpdate::Run(run_id) => put(update_state.run_id, Some(run_id)),
            StreamUpdate::Text(text) => {
                edit(update_state.reply, |reply| {
                    if let Some(reply) = reply {
                        reply.push_str(&text);
                    }
                });
            }
        }
    })
    .await;

    if !state.current(generation) {
        return;
    }
    if result.is_err() { state.approvals.refresh(); }
    match result {
        Ok(turn) if !turn.pending.is_empty() => {
            state.approvals.paused(turn.pending);
            put(state.draft, String::new());
            put(state.busy, false);
        }
        Ok(turn) => complete_reply(state, project, loaded, generation, turn.text).await,
        Err(message) if code_agent => {
            reload(state, project, loaded, generation, Some(message)).await;
        }
        Err(message) if read_only => {
            if let Some(message) = state.pending_user.peek().clone() {
                edit(state.messages, |messages| messages.push(message));
            }
            if let Some(reply) = state.reply.peek().clone().filter(|reply| !reply.is_empty()) {
                edit(state.messages, |messages| {
                    messages.push(local_message(generation, "assistant", &reply));
                });
            }
            state.clear_turn();
            put(state.error, Some(format!(
                "{message} This read-only turn was not saved."
            )));
        }
        Err(message) => {
            if let Some(reply) = state.reply.peek().clone().filter(|reply| !reply.is_empty()) {
                edit(state.messages, |messages| {
                    messages.push(local_message(generation, "assistant", &reply));
                });
            }
            state.clear_turn();
            put(state.error, Some(format!(
                "{message} The user message was saved; the partial assistant reply was not. Reload before retrying."
            )));
        }
    }
}

async fn abort_turn(state: ConversationState, project: String, loaded: Loaded) {
    if !*state.busy.peek() {
        return;
    }
    let generation = state.next_generation();
    let run_id = state.run_id.peek().clone();
    let result = client::abort(
        &project,
        &loaded.agent.id,
        &loaded.thread.id,
        &loaded.resource_id,
        run_id.as_deref(),
    )
    .await;
    if !state.current(generation) {
        return;
    }
    match result {
        Ok(result) => {
            let message = if result.aborted {
                "Chat turn aborted."
            } else if result.reason.as_deref() == Some("finished") {
                "The turn had already finished; reloaded its saved history."
            } else {
                "No active turn was aborted; reloaded the canonical chat history."
            };
            reload(state, project, loaded, generation, Some(message.to_owned())).await;
        }
        Err(message) => {
            put(state.error, Some(format!(
                "Abort could not be confirmed: {message}. Try Abort again or Reload before sending another message."
            )));
        }
    }
}
