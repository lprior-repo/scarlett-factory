use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::{AgentTab, ConversationTab, ProjectPage, channels};
use crate::{api, pages::live_chats::{AgentEntry, Chat, client}, routes::Route, screens::workflows::observability::{ObservabilityFilters, TraceResults}, workflow_runs::workflow_project};

#[component]
pub(crate) fn PlaygroundAgents(project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Agents", active: "agents", AgentDirectory {} } }
}

#[component]
fn AgentDirectory() -> Element {
    let project = workflow_project().0;
    let key = project.clone();
    let mut agents = use_resource(move || {
        let project = key.clone();
        async move { client::agents(&project).await }
    });
    rsx! {
        main { class: "workflow-history",
            h1 { "Agents" }
            match &*agents.read() {
                None => rsx! { p { role: "status", "Loading agents…" } },
                Some(Err(error)) => rsx! {
                    p { role: "alert", "{error}" }
                    button { r#type: "button", onclick: move |_| agents.restart(), "Try again" }
                },
                Some(Ok(agents)) if agents.is_empty() => rsx! { p { "No published agents in this project." } },
                Some(Ok(agents)) => rsx! { AgentDirectoryEntries { agents: agents.clone(), project_id: project.clone() } },
            }
        }
    }
}

#[component]
fn AgentDirectoryEntries(agents: Vec<client::Agent>, project_id: String) -> Element {
    rsx! {
        ul {
            for agent in agents {
                li { key: "{agent.id}",
                    Link { to: Route::AgentIndex { agent_id: agent.id.clone(), project: Some(project_id.clone()) }, "{agent.name}" }
                    if !agent.description.is_empty() { p { "{agent.description}" } }
                    Link { to: Route::AgentPage { agent_id: agent.id.clone(), tab: AgentTab::Session, project: Some(project_id.clone()) }, "Start session" }
                }
            }
        }
    }
}

#[component]
pub(crate) fn AgentIndex(agent_id: String, project: Option<String>) -> Element {
    rsx! { AgentPage { agent_id, tab: AgentTab::Overview, project } }
}

#[component]
pub(crate) fn AgentPage(agent_id: String, tab: AgentTab, project: Option<String>) -> Element {
    rsx! {
        ProjectPage { project, title: "Agent", active: "agents",
            AgentPanel { key: "{agent_id}/{tab}", agent_id, tab, thread_id: None }
        }
    }
}

#[component]
pub(crate) fn AgentConversation(agent_id: String, tab: ConversationTab, thread_id: String, project: Option<String>) -> Element {
    let tab = match tab {
        ConversationTab::Session => AgentTab::Session,
        ConversationTab::Chat => AgentTab::Chat,
        ConversationTab::Threads => AgentTab::Threads,
    };
    rsx! {
        ProjectPage { project, title: "Agent conversation", active: "agents",
            AgentPanel { key: "{agent_id}/{tab}/{thread_id}", agent_id, tab, thread_id: Some(thread_id) }
        }
    }
}

const AGENT_LINKS: [(AgentTab, &str); 7] = [
    (AgentTab::Overview, "Overview"), (AgentTab::Settings, "Settings"),
    (AgentTab::Session, "Session"), (AgentTab::Chat, "Chat"),
    (AgentTab::Threads, "Threads"), (AgentTab::Channels, "Channels"),
    (AgentTab::Traces, "Traces"),
];

#[component]
fn AgentNavigation(project_id: String, agent_id: String, tab: AgentTab) -> Element {
    rsx! {
        nav { aria_label: "Agent sections", class: "flex flex-wrap gap-3",
            Link { to: Route::PlaygroundAgents { project: Some(project_id.clone()) }, "Agents" }
            for (destination, label) in AGENT_LINKS {
                Link {
                    key: "{destination}",
                    to: Route::AgentPage { agent_id: agent_id.clone(), tab: destination, project: Some(project_id.clone()) },
                    aria_current: if tab == destination { "page" } else { "false" },
                    "{label}"
                }
            }
        }
    }
}

#[component]
fn AgentPanel(agent_id: String, tab: AgentTab, thread_id: Option<String>) -> Element {
    let project = workflow_project().0;
    let thread = match tab {
        AgentTab::Session => Some(ConversationTab::Session),
        AgentTab::Chat => Some(ConversationTab::Chat),
        AgentTab::Threads if thread_id.is_some() => Some(ConversationTab::Threads),
        _ => None,
    };
    let body = if let Some(tab) = thread {
        rsx! { Chat { project_id: project.clone(), chat_id: thread_id, entry: Some(AgentEntry { agent_id: agent_id.clone(), tab }) } }
    } else {
        match tab {
            AgentTab::Channels => rsx! { channels::AgentChannels { agent_id: agent_id.clone(), project_id: project.clone() } },
            AgentTab::Threads => rsx! { AgentThreads { agent_id: agent_id.clone(), project_id: project.clone() } },
            AgentTab::Traces => rsx! { AgentTraces { agent_id: agent_id.clone() } },
            _ => rsx! { AgentProfile { agent_id: agent_id.clone(), project_id: project.clone(), tab } },
        }
    };
    rsx! {
        main { class: "workflow-history",
            AgentNavigation { project_id: project, agent_id, tab }
            {body}
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Profile {
    #[serde(flatten)]
    agent: client::Agent,
    #[serde(default)]
    model: Option<Value>,
}

#[component]
fn AgentProfile(agent_id: String, project_id: String, tab: AgentTab) -> Element {
    let project = project_id.clone();
    let id = agent_id.clone();
    let mut profile = use_resource(move || {
        let project = project.clone();
        let url = format!("/api/agents/{}", api::encode(&id));
        async move { api::get_project::<Profile>(&url, &project).await }
    });
    rsx! {
        match &*profile.read() {
            None => rsx! { p { role: "status", "Loading agent…" } },
            Some(Err(error)) => rsx! {
                p { role: "alert", "{error}" }
                button { r#type: "button", onclick: move |_| profile.restart(), "Try again" }
            },
            Some(Ok(profile)) => rsx! { ProfileDetails { profile: profile.clone(), project_id, tab } },
        }
    }
}

#[component]
fn ProfileDetails(profile: Profile, project_id: String, tab: AgentTab) -> Element {
    let Profile { agent, model } = profile;
    let model_name = match model.as_ref() {
        Some(Value::String(name)) => Some(name.as_str()),
        Some(model) => model.get("name").or_else(|| model.get("modelId")).and_then(Value::as_str),
        None => None,
    };
    let address = |tab| Route::AgentPage { agent_id: agent.id.clone(), tab, project: Some(project_id.clone()) };
    rsx! {
        h1 { "{agent.name}" }
        p { "{agent.description}" }
        match tab {
            AgentTab::Settings => rsx! {
                h2 { "Agent settings" }
                dl {
                    dt { "Model" }
                    dd { {model_name.unwrap_or("Not advertised")} }
                    dt { "Memory" }
                    dd { if agent.read_only() { "Read-only" } else if agent.memory.is_some() { "Configured" } else { "Not configured" } }
                }
                Link { to: Route::EditAgent { agent_id: agent.id.clone(), section: Vec::new(), project: Some(project_id.clone()), versionId: None }, "Open settings editor" }
                Link { to: address(AgentTab::Overview), "Back to overview" }
            },
            _ => rsx! {
                h2 { "Overview" }
                p { "Model: " {model_name.unwrap_or("Not advertised")} }
                Link { to: address(AgentTab::Session), "Start a session" }
                Link { to: address(AgentTab::Threads), "Resume a conversation" }
                Link { to: address(AgentTab::Settings), "Agent settings" }
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ThreadPage {
    threads: Vec<client::Thread>,
    has_more: bool,
}

#[component]
fn AgentThreads(agent_id: String, project_id: String) -> Element {
    let mut page = use_signal(|| 0_u32);
    let project = project_id.clone();
    let agent = agent_id.clone();
    let mut threads = use_resource(move || {
        let project = project.clone();
        let agent = agent.clone();
        let page = page();
        async move {
            let metadata = client::agent_metadata(&agent).to_string();
            let url = format!("/api/memory/threads?agentId={}&metadata={}&perPage=25&page={page}", api::encode(&agent), api::encode(&metadata));
            api::get_project::<ThreadPage>(&url, &project).await
        }
    });
    rsx! {
        h1 { "Threads" }
        Link { to: Route::AgentPage { agent_id: agent_id.clone(), tab: AgentTab::Chat, project: Some(project_id.clone()) }, "New chat" }
        match &*threads.read() {
            _ if threads.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading threads…" } },
            None => rsx! { p { role: "status", "Loading threads…" } },
            Some(Err(error)) => rsx! {
                p { role: "alert", "{error}" }
                button { r#type: "button", onclick: move |_| threads.restart(), "Try again" }
            },
            Some(Ok(result)) => rsx! {
                ThreadLinks { threads: result.threads.clone(), agent_id: agent_id.clone(), project_id: project_id.clone() }
                button { r#type: "button", disabled: page() == 0, onclick: move |_| page.set(page().saturating_sub(1)), "Previous" }
                button { r#type: "button", disabled: !result.has_more, onclick: move |_| page.set(page().saturating_add(1)), "Next" }
            },
        }
    }
}

#[component]
fn ThreadLinks(threads: Vec<client::Thread>, agent_id: String, project_id: String) -> Element {
    let visible: Vec<_> = threads.iter().filter(|thread| thread.agent_id() == Some(agent_id.as_str())).collect();
    rsx! {
        if visible.is_empty() { p { "No conversations on this page." } }
        ul { for thread in visible {
            li { key: "{thread.id}",
                Link { to: Route::AgentConversation { agent_id: agent_id.clone(), tab: ConversationTab::Threads, thread_id: thread.id.clone(), project: Some(project_id.clone()) }, {thread.title()} }
            }
        } }
    }
}

#[component]
fn AgentTraceHeading(project_id: String, filters: ObservabilityFilters) -> Element {
    rsx! {
        h1 { "Agent traces" }
        Link { to: Route::ObservabilityTraces { filters }.in_project(&project_id), "Open trace explorer" }
    }
}

#[component]
fn AgentTraces(agent_id: String) -> Element {
    let project_id = workflow_project().0;
    let mut page = use_signal(|| 0_u64);
    let filters = ObservabilityFilters { entity_type: Some("agent".into()), entity_id: Some(agent_id), page: page(), ..Default::default() };
    rsx! { AgentTraceHeading { project_id, filters: filters.clone() } TraceResults { key: "{filters}", filters, on_page: move |next| page.set(next) } }
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
