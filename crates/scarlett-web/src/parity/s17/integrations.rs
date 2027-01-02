use dioxus::prelude::*;
use serde_json::Value;

use super::api::{AuthorizeInput, connection_id, connection_label, display_name, text};
use super::common::{
    ConfirmAction, ErrorNotice, Loading, ScreenContext, author_key, author_label,
    group_connections, open_popup, owner_labels, sleep,
};

#[derive(Clone, Debug, PartialEq)]
enum Load {
    Idle,
    Loading,
    Ready(Vec<Value>),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
struct DisconnectRequest {
    provider: String,
    connection: String,
    force: bool,
}

#[component]
pub fn IntegrationsScreen(context: ScreenContext) -> Element {
    let mut provider = use_signal(String::new);
    let mut toolkit = use_signal(String::new);
    let mut label = use_signal(String::new);
    let mut provider_retry = use_signal(|| 0usize);
    let mut toolkit_retry = use_signal(|| 0usize);
    let mut connections_retry = use_signal(|| 0usize);
    let mut authorization = use_signal(|| None::<Result<(String, String), String>>);
    let mut authorization_generation = use_signal(|| 0u64);
    let mut authorizing = use_signal(|| false);
    let mut disconnecting = use_signal(|| None::<String>);
    let mut disconnect_generation = use_signal(|| 0u64);
    let mut disconnect_error = use_signal(|| None::<String>);
    let mut disconnect_request = use_signal(|| None::<DisconnectRequest>);
    let mut pinned = use_signal(|| None::<String>);
    let mut authorize_request = use_signal(|| None::<(String, AuthorizeInput)>);
    use_drop(move || {
        authorization_generation += 1;
        disconnect_generation += 1;
    });
    let provider_client = context.client.clone();
    let toolkit_client = context.client.clone();
    let connections_client = context.client.clone();
    let providers = use_resource(move || {
        let client = provider_client.clone();
        let _ = provider_retry();
        async move {
            client
                .tool_providers()
                .await
                .map_err(|error| error.to_string())
        }
    });
    let toolkits = use_resource(move || {
        let client = toolkit_client.clone();
        let provider = provider();
        let _ = toolkit_retry();
        async move {
            let result = if provider.is_empty() {
                Ok(Vec::new())
            } else {
                client
                    .toolkits(&provider)
                    .await
                    .map_err(|error| error.to_string())
            };
            (provider, result)
        }
    });
    let mut connections = use_resource(move || {
        let client = connections_client.clone();
        let provider = provider();
        let toolkit = toolkit();
        let _ = connections_retry();
        async move {
            let result = if provider.is_empty() || toolkit.is_empty() {
                Ok(Vec::new())
            } else {
                client
                    .connections(&provider, &toolkit)
                    .await
                    .map_err(|error| error.to_string())
            };
            (provider, toolkit, result)
        }
    });
    let authorize_client = context.client.clone();
    let authorize = use_callback(move |(provider_id, input): (String, AuthorizeInput)| {
        let client = authorize_client.clone();
        authorization_generation += 1;
        let generation = authorization_generation();
        authorizing.set(true);
        authorization.set(None);
        disconnect_error.set(None);
        spawn(async move {
            let outcome = async {
                let response = client
                    .authorize(&provider_id, input)
                    .await
                    .map_err(|error| error.to_string())?;
                let url = text(&response, "url").to_owned();
                let auth_id = text(&response, "authId").to_owned();
                if url.is_empty() || auth_id.is_empty() {
                    return Err(
                        "The provider returned an incomplete authorization response".to_owned()
                    );
                }
                if !open_popup(&url) {
                    return Err("Popup blocked. Please allow popups for this site.".to_owned());
                }
                for _ in 0..150 {
                    if !sleep(2000).await {
                        return Err("Authorization timed out".to_owned());
                    }
                    match client.auth_status(&provider_id, &auth_id).await {
                        Ok(status) => match text(&status, "status") {
                            "completed" => return Ok((auth_id.clone(), "completed".to_owned())),
                            "failed" => {
                                let message = text(&status, "error");
                                return Err(if message.is_empty() {
                                    "Authorization failed".to_owned()
                                } else {
                                    message.to_owned()
                                });
                            }
                            _ => {}
                        },
                        Err(error) => return Err(error.to_string()),
                    }
                }
                Err("Authorization timed out".to_owned())
            }
            .await;
            if authorization_generation() != generation {
                return;
            }
            authorizing.set(false);
            match outcome {
                Ok(success) => {
                    label.set(String::new());
                    authorization.set(Some(Ok(success)));
                    connections.restart();
                }
                Err(error) => authorization.set(Some(Err(error))),
            }
        });
    });
    let authorize_runner = authorize.clone();
    let authorize_retry = move |_: ()| {
        if let Some((provider_id, input)) = authorize_request.peek().clone() {
            authorize_runner.call((provider_id, input));
        }
    };
    let provider_items = providers.read().clone();
    let toolkit_items = toolkits.read().clone();
    let connection_items = connections.read().clone();
    let selected_provider = provider();
    let selected_toolkit = toolkit();
    let provider_load = match provider_items.as_ref() {
        None => Load::Loading,
        Some(Err(error)) => Load::Failed(error.clone()),
        Some(Ok(items)) => Load::Ready(items.clone()),
    };
    let toolkit_load = if selected_provider.is_empty() {
        Load::Idle
    } else {
        match toolkit_items.as_ref() {
            Some((loaded_provider, Ok(items))) if loaded_provider == &selected_provider => {
                Load::Ready(items.clone())
            }
            Some((loaded_provider, Err(error))) if loaded_provider == &selected_provider => {
                Load::Failed(error.clone())
            }
            _ => Load::Loading,
        }
    };
    let connection_load = if selected_provider.is_empty() || selected_toolkit.is_empty() {
        Load::Idle
    } else {
        match connection_items.as_ref() {
            Some((loaded_provider, loaded_toolkit, Ok(items)))
                if loaded_provider == &selected_provider && loaded_toolkit == &selected_toolkit =>
            {
                Load::Ready(items.clone())
            }
            Some((loaded_provider, loaded_toolkit, Err(error)))
                if loaded_provider == &selected_provider && loaded_toolkit == &selected_toolkit =>
            {
                Load::Failed(error.clone())
            }
            _ => Load::Loading,
        }
    };
    let groups = match &connection_load {
        Load::Ready(items) => group_connections(items, context.tool_provider_admin()),
        _ => Vec::new(),
    };
    let labels = owner_labels(&groups);
    rsx! { section { class: "parity-screen parity-integrations",
        nav { class: "breadcrumb", aria_label: "breadcrumb", ol { li { "Integrations" } } }
        h1 { class: "sr-only", "Integrations" }
        p { "Connect a tool provider to give your agents access to external services. Pick a provider and toolkit, then authorize a connection." }
        div { class: "parity-integration-form",
            label { r#for: "integration-provider", "Provider" }
            select { id: "integration-provider", value: "{provider()}", disabled: matches!(provider_load, Load::Loading), onchange: move |event| {
                provider.set(event.value()); toolkit.set(String::new()); authorization.set(None); authorization_generation += 1; authorizing.set(false);
                disconnecting.set(None); disconnect_generation += 1; disconnect_error.set(None);
            },
                option { value: "", match &provider_load { Load::Loading => "Loading providers…", Load::Failed(_) => "Couldn't load providers", _ => "Select provider" } }
                if let Load::Ready(items) = &provider_load { for item in items { option { key: "{text(item, \"id\")}", value: "{text(item, \"id\")}", selected: provider() == text(item, "id"), "{display_name(item)} ({text(item, \"id\")})" } } }
            }
            if let Load::Failed(error) = &provider_load { ErrorNotice { message: error.clone(), onretry: move |_| provider_retry += 1 } }
            label { r#for: "integration-toolkit", "Toolkit" }
            select { id: "integration-toolkit", value: "{toolkit()}", disabled: provider().is_empty() || matches!(toolkit_load, Load::Loading), onchange: move |event| {
                toolkit.set(event.value()); authorization.set(None); authorization_generation += 1; authorizing.set(false);
                disconnecting.set(None); disconnect_generation += 1; disconnect_error.set(None);
            },
                option { value: "", match &toolkit_load { Load::Loading => "Loading toolkits…", Load::Failed(_) => "Couldn't load toolkits", _ => "Select toolkit" } }
                if let Load::Ready(items) = &toolkit_load { for item in items { option { key: "{super::api::toolkit_slug(item)}", value: "{super::api::toolkit_slug(item)}", selected: toolkit() == super::api::toolkit_slug(item), "{display_name(item)}" } } }
            }
            if let Load::Failed(error) = &toolkit_load { ErrorNotice { message: error.clone(), onretry: move |_| toolkit_retry += 1 } }
            label { r#for: "integration-label", "Label (optional)" }
            input { id: "integration-label", r#type: "text", placeholder: "My personal Gmail", value: "{label()}", disabled: provider().is_empty() || toolkit().is_empty(), oninput: move |event| label.set(event.value()) }
            button { r#type: "button", disabled: provider().is_empty() || toolkit().is_empty() || authorizing(), onclick: move |_| {
                let provider_id = provider();
                let toolkit_id = toolkit();
                let input = AuthorizeInput { toolkit: toolkit_id.clone(), label: (!label().is_empty()).then(|| label()) };
                authorize_request.set(Some((provider_id.clone(), input.clone())));
                authorize.call((provider_id, input));
            }, if authorizing() { "Waiting for authorization" } else { "Connect" } }
            match authorization() {
                Some(Ok((id, status))) => rsx! { p { role: "status", "Authorized: {id} (status: {status})" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error, onretry: authorize_retry } },
                None => rsx! {},
            }
        }
        section { class: "parity-existing-connections",
            h2 { "Existing connections" }
            match &connection_load {
                Load::Idle => rsx! { p { "Pick a provider and toolkit to list connections." } },
                Load::Loading => rsx! { Loading { label: "connections" } },
                Load::Failed(error) => rsx! { ErrorNotice { message: error.clone(), onretry: move |_| connections_retry += 1 } },
                Load::Ready(items) if items.is_empty() => rsx! { p { "No connections." } },
                Load::Ready(items) => {
                    if groups.is_empty() { rsx! { ConnectionRows { items: items.clone(), labels: Vec::new(), context: context.clone(), disconnecting, disconnect_generation, disconnect_error, provider: provider(), onchanged: move |_| connections.restart(), disconnect_request, pinned } } }
                    else { rsx! { for group in &groups {
                        ConnectionGroup { group: group.clone(), labels: labels.clone(), context: context.clone(), disconnecting, disconnect_generation, disconnect_error, provider: provider(), onchanged: move |_| connections.restart(), disconnect_request, pinned }
                    } } }
                }
            }
        }
    } }
}

#[component]
fn ConnectionGroup(
    group: (String, Vec<Value>),
    labels: Vec<(String, String)>,
    context: ScreenContext,
    disconnecting: Signal<Option<String>>,
    disconnect_generation: Signal<u64>,
    disconnect_error: Signal<Option<String>>,
    provider: String,
    onchanged: EventHandler<()>,
    disconnect_request: Signal<Option<DisconnectRequest>>,
    pinned: Signal<Option<String>>,
) -> Element {
    let key = group.0;
    let label = labels
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| key.clone());
    rsx! { section { key: "{key}",
        h3 { if key == "shared" { "Shared" } else { "Owned by {label}" } }
        ConnectionRows { items: group.1, labels, context, disconnecting, disconnect_generation, disconnect_error, provider, onchanged, disconnect_request, pinned }
    } }
}

#[component]
fn ConnectionRows(
    items: Vec<Value>,
    labels: Vec<(String, String)>,
    context: ScreenContext,
    mut disconnecting: Signal<Option<String>>,
    mut disconnect_generation: Signal<u64>,
    mut disconnect_error: Signal<Option<String>>,
    provider: String,
    onchanged: EventHandler<()>,
    mut disconnect_request: Signal<Option<DisconnectRequest>>,
    mut pinned: Signal<Option<String>>,
) -> Element {
    let admin = context.tool_provider_admin();
    let mut confirming = use_signal(|| None::<String>);
    let disconnect = use_callback(move |request: DisconnectRequest| {
        if disconnecting.peek().is_some() {
            return;
        }
        disconnect_generation += 1;
        let generation = disconnect_generation();
        disconnecting.set(Some(request.connection.clone()));
        disconnect_error.set(None);
        let client = context.client.clone();
        spawn(async move {
            let result = client
                .disconnect(&request.provider, &request.connection, request.force)
                .await;
            if disconnect_generation() != generation {
                return;
            }
            disconnecting.set(None);
            match result {
                Ok(_) => {
                    confirming.set(None);
                    pinned.set(None);
                    disconnect_request.set(None);
                    onchanged.call(());
                }
                Err(error)
                    if error.status == Some(409)
                        && error.message.contains("still pinned by")
                        && error.message.contains("force=true") =>
                {
                    pinned.set(Some(request.connection));
                }
                Err(error) => {
                    confirming.set(None);
                    disconnect_error.set(Some(error.to_string()));
                }
            }
        });
    });
    let disconnect_runner = disconnect.clone();
    let retry_disconnect = move |_: ()| {
        if let Some(request) = disconnect_request.peek().clone() {
            disconnect_runner.call(request);
        }
    };
    let rows = items.iter().map(|item| {
        let id = connection_id(item).to_owned();
        let confirm_id = id.clone();
        let disconnect_id = id.clone();
        let owner = labels.iter().find(|(key, _)| *key == author_key(item)).map(|(_, label)| label.clone()).unwrap_or_else(|| author_label(item));
        let provider = provider.clone();
        let forced = pinned().as_deref().map(|value| value.as_str()) == Some(disconnect_id.as_str());
        let confirm_request = DisconnectRequest { provider: provider.clone(), connection: disconnect_id.clone(), force: forced };
        rsx! { li { key: "{id}",
            span { "{connection_label(item)}" }
            if admin { span { "{owner}" } }
            span { "{text(item, \"status\")}" }
            button { r#type: "button", disabled: disconnecting().is_some(), onclick: move |_| {
                if disconnecting.peek().is_some() { return; }
                confirming.set(Some(confirm_id.clone()));
            }, "Disconnect" }
            if confirming().as_deref() == Some(disconnect_id.as_str()) {
                ConfirmAction {
                    title: if forced { "Disconnect pinned connection?".to_owned() } else { "Disconnect connection?".to_owned() },
                    description: if forced {
                        format!("{} is still used by an agent. Disconnect it anyway?", connection_label(item))
                    } else {
                        format!("Disconnect {}? Agents will no longer be able to use this connection.", connection_label(item))
                    },
                    confirm_label: if forced { "Disconnect anyway" } else { "Disconnect" },
                    pending: disconnecting().is_some(),
                    oncancel: move |_| { confirming.set(None); if forced { pinned.set(None); } },
                    onconfirm: move |_| { disconnect_request.set(Some(confirm_request.clone())); disconnect.call(confirm_request.clone()); },
                }
            }
        } }
    }).collect::<Vec<_>>();
    rsx! { ul { for row in rows { {row} } }
        if let Some(error) = disconnect_error() { ErrorNotice { message: error, onretry: retry_disconnect } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parity::s17::common::{group_connections, owner_labels};
    use serde_json::json;

    #[test]
    fn admin_groups_are_ordered_and_same_named_owners_are_disambiguated() {
        let items = vec![
            json!({"id": "1", "authorId": "a", "author": {"name": "Sam", "email": "a@example.test"}}),
            json!({"id": "2", "authorId": "b", "author": {"name": "Sam", "email": "b@example.test"}}),
            json!({"id": "3", "scope": "shared"}),
        ];
        let groups = group_connections(&items, true);
        assert_eq!(
            groups
                .iter()
                .map(|group| group.0.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b", "shared"]
        );
        let labels = owner_labels(&groups);
        assert!(
            labels
                .iter()
                .any(|(_, label)| label.contains("a@example.test"))
        );
        assert!(
            labels
                .iter()
                .any(|(_, label)| label.contains("b@example.test"))
        );
    }
}
