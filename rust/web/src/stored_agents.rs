use dioxus::prelude::*;
use serde::Deserialize;

use crate::{ErrorNotice, Route, api};

const AGENTS: &str = "/api/stored/agents";
const AGENT_PAGE_SIZE: u32 = 100;
const VERSION_PAGE_SIZE: u32 = 20;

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

async fn agents() -> Result<Vec<Agent>, api::ApiError> {
    let response: AgentList =
        api::get(&format!("{AGENTS}?status=published&page=0&perPage={AGENT_PAGE_SIZE}")).await?;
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

#[component]
pub(super) fn StoredAgents() -> Element {
    let mut catalog = use_resource(agents);
    let mut selected = use_signal(|| None::<String>);
    let mut versions_state = use_signal(|| None::<Result<Vec<Version>, String>>);
    let mut busy = use_signal(|| false);
    let mut notice = use_signal(|| None::<Result<String, String>>);
    let mut versions_request = use_signal(|| 0_u64);

    rsx! {
        main { class: "workflow-history", "data-testid": "stored-agents",
            Link { to: Route::Home {}, "Back to Scarlett" }
            h1 { "Stored agents" }
            p { "Choose a published stored agent to review its versions and select its active version." }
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
                                    disabled: busy(),
                                    aria_pressed: selected.read().as_deref() == Some(agent.id.as_str()),
                                    onclick: {
                                        let id = agent.id.clone();
                                        move |_| {
                                            if busy() { return; }
                                            let request = versions_request() + 1;
                                            versions_request.set(request);
                                            selected.set(Some(id.clone()));
                                            versions_state.set(None);
                                            notice.set(None);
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
            if let Some(agent_id) = selected.read().clone() {
                h2 { "Versions for {agent_id}" }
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
                                            disabled: busy(),
                                            onclick: {
                                                let agent_id = agent_id.clone();
                                                let version_id = version.id.clone();
                                                move |_| {
                                                    if busy() { return; }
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
            if let Some(message) = notice.read().as_ref() {
                match message {
                    Ok(text) => rsx! { p { role: "status", "{text}" } },
                    Err(text) => rsx! { ErrorNotice { message: text.clone() } },
                }
            }
        }
    }
}
