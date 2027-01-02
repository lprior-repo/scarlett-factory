use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;

#[derive(Clone, Deserialize)]
struct Platform {
    id: String,
    name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installation {
    agent_id: String,
    status: String,
}

#[component]
pub(super) fn AgentChannels(agent_id: String, project_id: String) -> Element {
    let project = project_id.clone();
    let mut platforms = use_resource(move || {
        let project = project.clone();
        async move { api::get_project::<Vec<Platform>>("/api/channels/platforms", &project).await }
    });
    rsx! {
        h1 { "Channels" }
        match &*platforms.read() {
            None => rsx! { p { role: "status", "Loading channels…" } },
            Some(Err(error)) => rsx! {
                p { role: "alert", "{error}" }
                button { r#type: "button", onclick: move |_| platforms.restart(), "Try again" }
            },
            Some(Ok(items)) if items.is_empty() => rsx! { p { "No channel platforms are configured." } },
            Some(Ok(items)) => rsx! {
                for platform in items {
                    Channel { key: "{platform.id}", platform: platform.id.clone(), name: platform.name.clone(), project_id: project_id.clone(), agent_id: agent_id.clone() }
                }
            },
        }
    }
}

#[component]
fn Channel(platform: String, name: String, project_id: String, agent_id: String) -> Element {
    let base = format!("/api/channels/{}", api::encode(&platform));
    let list = format!("{base}/installations");
    let project = project_id.clone();
    let mut installations = use_resource(move || {
        let list = list.clone();
        let project = project.clone();
        async move { api::get_project::<Vec<Installation>>(&list, &project).await }
    });
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<&'static str>);
    let [connect, reconcile, disconnect] = [Action::Connect, Action::Reconcile, Action::Disconnect].map(|action| {
        let base = base.clone();
        let project = project_id.clone();
        let agent = agent_id.clone();
        EventHandler::new(move |token: Option<String>| {
            if busy() { return; }
            busy.set(true);
            failure.set(None);
            let project = project.clone();
            let (url, body) = action.request(&base, &agent, token);
            spawn(async move {
                if api::post_project::<Value>(&url, &project, &body).await.is_ok() {
                    installations.restart();
                } else {
                    failure.set(Some("The channel change could not be completed."));
                }
                busy.set(false);
            });
        })
    });
    rsx! {
        section {
            h2 { "{name}" }
            if let Some(message) = failure() { p { role: "alert", "{message}" } }
            match &*installations.read() {
                _ if installations.state()() == UseResourceState::Pending => rsx! { p { role: "status", "Loading installation…" } },
                None => rsx! { p { role: "status", "Loading installation…" } },
                Some(Err(error)) => rsx! {
                    p { role: "alert", "{error}" }
                    button { r#type: "button", onclick: move |_| installations.restart(), "Try again" }
                },
                Some(Ok(items)) => match installation_status(items, &agent_id) {
                    Some(status) if status != "disconnected" => rsx! {
                        p { "Status: {status}" }
                        button { r#type: "button", disabled: busy(), onclick: move |_| reconcile.call(None), "Refresh connection" }
                        button { r#type: "button", disabled: busy(), onclick: move |_| disconnect.call(None), "Disconnect" }
                    },
                    _ => rsx! {
                        p { "Not connected" }
                        if platform == "slack" {
                            form {
                                onsubmit: move |event: FormEvent| {
                                    event.prevent_default();
                                    if let Some(token) = crate::ui::form_text(&event, "token") {
                                        connect.call(Some(token));
                                    }
                                },
                                label { "Bot token" input { name: "token", r#type: "password", autocomplete: "off", required: true, maxlength: 4096, disabled: busy() } }
                                button { r#type: "submit", disabled: busy(), "Connect" }
                            }
                        }
                    },
                },
            }
        }
    }
}

fn installation_status<'a>(installations: &'a [Installation], agent: &str) -> Option<&'a str> {
    installations.iter().find(|item| item.agent_id == agent).map(|item| item.status.as_str())
}

#[derive(Clone, Copy)]
enum Action { Connect, Reconcile, Disconnect }

impl Action {
    fn request(self, base: &str, agent: &str, token: Option<String>) -> (String, Value) {
        match self {
            Self::Connect => (format!("{base}/connect"), json!({"agentId":agent,"options":{"botToken":token}})),
            Self::Reconcile => (format!("{base}/{}/reconcile", api::encode(agent)), json!({})),
            Self::Disconnect => (format!("{base}/{}/disconnect", api::encode(agent)), json!({})),
        }
    }
}

#[cfg(test)]
#[path = "channel_tests.rs"]
mod tests;
