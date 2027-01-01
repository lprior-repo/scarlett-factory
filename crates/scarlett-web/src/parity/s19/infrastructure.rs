use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::ScreenContext;
use super::api::{BuilderClient, ClientError};
use super::common::{permission_denied, visible_error};
use super::model::{
    BUILDER_INFRASTRUCTURE, BrowserInfrastructure, ConfigEntry, WorkspaceInfrastructure,
};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
struct InfrastructureStatus {
    channels: StatusChannels,
    browser: BrowserInfrastructure,
    registries: Value,
    workspace: WorkspaceInfrastructure,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct StatusChannels {
    providers: Vec<StatusChannel>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
struct StatusChannel {
    id: String,
    name: String,
    is_configured: bool,
    route_count: u64,
}

pub fn infrastructure(client: BuilderClient, context: ScreenContext) -> Element {
    let mut reload = use_signal(|| 0_u64);
    let request_client = client.clone();
    let can_read = context.access.can_read_infrastructure;
    let loaded = use_resource(move || {
        let client = request_client.clone();
        let revision = reload();
        async move {
            let _ = revision;
            if !can_read {
                return Err(ClientError::new(Some(403), "Permission denied"));
            }
            client.get(BUILDER_INFRASTRUCTURE.to_owned()).await
        }
    });
    let data = loaded.read().clone();

    rsx! {
        main { class: "builder-infrastructure", "data-testid": "infrastructure",
            header {
                h1 { "Infrastructure" }
                p { "Deployment-level defaults Agent Builder applies when users create or run builder agents." }
            }
            match data {
                None => rsx! {
                    p { class: "builder-loading", role: "status", "Loading infrastructure configuration…" }
                },
                Some(Err(error)) => rsx! {
                    section { class: "error", role: "alert",
                        if permission_denied(&error) {
                            h2 { "Permission denied" }
                            p { "You do not have permission to view Agent Builder infrastructure." }
                        } else {
                            h2 { "Infrastructure configuration unavailable." }
                            p { "{visible_error(&error)}" }
                            button {
                                r#type: "button",
                                onclick: move |_| reload += 1,
                                "Retry"
                            }
                        }
                    }
                },
                Some(Ok(data)) => {
                    let InfrastructureStatus { channels, browser, registries, workspace } = data;
                    rsx! {
                        div { class: "infrastructure-sections",
                            {channels_section(&channels.providers)}
                            {browser_section(&browser)}
                            {registries_section(&registries)}
                            {workspace_section(&workspace)}
                        }
                    }
                },
            }
        }
    }
}

fn channels_section(providers: &[StatusChannel]) -> Element {
    rsx! {
        section { class: "infrastructure-section", aria_labelledby: "infrastructure-channels",
            h2 { id: "infrastructure-channels", "Channels" }
            if providers.is_empty() {
                p { class: "empty-state", "No configured channel providers for Agent Builder." }
            } else {
                ul { class: "infrastructure-list",
                    for provider in providers {
                        li { key: "{provider.id}",
                            article {
                                h3 { "{title_case(&provider.name)}" }
                                p { "Provider ID: {provider.id}, {provider.route_count} provider routes" }
                                {status_badge(provider.is_configured, if provider.is_configured { "Configured" } else { "Not configured" })}
                            }
                        }
                    }
                }
            }
        }
    }
}

fn browser_section(browser: &BrowserInfrastructure) -> Element {
    rsx! {
        section { class: "infrastructure-section", aria_labelledby: "infrastructure-browser",
            h2 { id: "infrastructure-browser", "Browser" }
            if let Some(provider) = browser.provider.as_deref().filter(|provider| !provider.is_empty()) {
                div { class: "infrastructure-browser-configured",
                    article {
                        h3 { "{title_case(provider)}" }
                        {status_badge(browser.registered, if browser.registered { "Provider available" } else { "Provider missing" })}
                    }
                    if let Some(environment) = browser.env.as_deref().filter(|environment| !environment.is_empty()) {
                        {detail_row("Environment".to_owned(), title_case(environment))}
                    }
                    {config_entries(&browser.config)}
                }
            } else {
                p { class: "empty-state", "No browser configured." }
            }
        }
    }
}

fn registries_section(registries: &Value) -> Element {
    let enabled = skills_sh_enabled(registries);
    rsx! {
        section { class: "infrastructure-section", aria_labelledby: "infrastructure-registries",
            h2 { id: "infrastructure-registries", "Registries" }
            article {
                h3 { "skills.sh" }
                p { "GitHub-backed public skills registry." }
                {status_badge(enabled, if enabled { "Enabled" } else { "Disabled" })}
            }
        }
    }
}

fn workspace_section(workspace: &WorkspaceInfrastructure) -> Element {
    rsx! {
        section { class: "infrastructure-section", aria_labelledby: "infrastructure-workspace",
            h2 { id: "infrastructure-workspace", "Workspace" }
            if workspace.r#type.as_deref().is_some_and(|kind| !kind.is_empty()) {
                div { class: "infrastructure-workspace-configured",
                    article {
                        h3 { "{workspace_title(workspace)}" }
                        {status_badge(workspace.has_filesystem, "Filesystem")}
                        {status_badge(workspace.has_sandbox, "Sandbox")}
                    }
                    {detail_row("Config type".to_owned(), workspace_config_type(workspace.r#type.as_deref()).to_owned())}
                    if let Some(id) = workspace.workspace_id.as_deref().filter(|id| !id.is_empty()) {
                        {detail_row("Workspace ID".to_owned(), id.to_owned())}
                    }
                    {detail_row("Name".to_owned(), workspace.name.as_deref().filter(|name| !name.is_empty()).unwrap_or("Not set").to_owned())}
                    {detail_row("Filesystem provider".to_owned(), title_case_or_not_set(workspace.filesystem_provider.as_deref()))}
                    {detail_row("Sandbox provider".to_owned(), title_case_or_not_set(workspace.sandbox_provider.as_deref()))}
                    {config_entries(&workspace.config)}
                }
            } else {
                p { class: "empty-state", "No workspace configured." }
            }
        }
    }
}

fn status_badge(ok: bool, label: &'static str) -> Element {
    rsx! {
        span { class: "infrastructure-status-badge", "data-ok": if ok { "true" } else { "false" }, "{label}" }
    }
}

fn detail_row(label: String, value: String) -> Element {
    rsx! {
        div { class: "infrastructure-detail-row",
            dt { "{label}" }
            dd { "{value}" }
        }
    }
}

fn config_entries(entries: &[ConfigEntry]) -> Element {
    rsx! {
        for entry in entries {
            {detail_row(format!("Config: {}", entry.key), title_case_or_not_set(entry.value.as_deref()))}
        }
    }
}

fn title_case(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut word_start = true;
    for character in value.chars() {
        if word_start {
            result.extend(character.to_uppercase());
        } else {
            result.push(character);
        }
        word_start = character.is_whitespace() || character == '-';
    }
    result
}

fn title_case_or_not_set(value: Option<&str>) -> String {
    value
        .filter(|value| !value.is_empty())
        .map(title_case)
        .unwrap_or_else(|| "Not set".to_owned())
}

fn skills_sh_enabled(registries: &Value) -> bool {
    registries
        .get("skillsSh")
        .and_then(|registry| registry.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn workspace_title(workspace: &WorkspaceInfrastructure) -> String {
    workspace
        .workspace_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .or(workspace.name.as_deref().filter(|name| !name.is_empty()))
        .unwrap_or("Inline workspace")
        .to_owned()
}

fn workspace_config_type(kind: Option<&str>) -> &'static str {
    if kind == Some("id") {
        "Registered workspace"
    } else {
        "Inline config"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn infrastructure_response_reads_upstream_channel_fields() {
        let status: InfrastructureStatus = serde_json::from_value(json!({
            "channels": {"providers": [{"id": "slack", "name": "slack", "isConfigured": true, "routeCount": 4}]},
            "browser": {"provider": null},
            "registries": {"skillsSh": {"enabled": true}},
            "workspace": {"type": "id", "workspaceId": "builder-workspace"}
        })).unwrap();
        assert_eq!(status.channels.providers[0].id, "slack");
        assert!(status.channels.providers[0].is_configured);
        assert_eq!(status.channels.providers[0].route_count, 4);
        assert!(skills_sh_enabled(&status.registries));
    }

    #[test]
    fn infrastructure_values_follow_upstream_title_case_and_defaults() {
        assert_eq!(title_case("slack"), "Slack");
        assert_eq!(title_case("my-browser_provider"), "My-Browser_provider");
        assert_eq!(title_case("local file-system"), "Local File-System");
        assert_eq!(title_case_or_not_set(None), "Not set");
        assert_eq!(title_case_or_not_set(Some("")), "Not set");
    }

    #[test]
    fn registry_defaults_to_disabled_when_status_is_missing() {
        assert!(!skills_sh_enabled(&Value::Null));
        assert!(!skills_sh_enabled(&json!({"skillsSh": {}})));
        assert!(!skills_sh_enabled(&json!({"skillsSh": {"enabled": false}})));
        assert!(skills_sh_enabled(&json!({"skillsSh": {"enabled": true}})));
    }

    #[test]
    fn workspace_labels_cover_registered_inline_and_unnamed_states() {
        let registered = WorkspaceInfrastructure {
            r#type: Some("id".into()),
            workspace_id: Some("workspace-1".into()),
            name: Some("Builder".into()),
            ..Default::default()
        };
        assert_eq!(workspace_title(&registered), "workspace-1");
        assert_eq!(
            workspace_config_type(registered.r#type.as_deref()),
            "Registered workspace"
        );
        let inline = WorkspaceInfrastructure {
            r#type: Some("inline".into()),
            ..Default::default()
        };
        assert_eq!(workspace_title(&inline), "Inline workspace");
        assert_eq!(
            workspace_config_type(inline.r#type.as_deref()),
            "Inline config"
        );
    }
}
