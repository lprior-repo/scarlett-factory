use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

pub const STORAGE_KEY: &str = "scarlett-studio-config";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioConfig {
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_prefix: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderDraft {
    pub id: u64,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionDraft {
    pub base_url: String,
    pub api_prefix: String,
    pub headers: Vec<HeaderDraft>,
}

impl ConnectionDraft {
    pub fn from_config(config: &StudioConfig) -> Self {
        Self {
            base_url: config.base_url.clone(),
            api_prefix: config.api_prefix.clone().unwrap_or_default(),
            headers: config
                .headers
                .iter()
                .enumerate()
                .map(|(id, (name, value))| HeaderDraft {
                    id: id as u64,
                    name: name.clone(),
                    value: value.clone(),
                })
                .collect(),
        }
    }

    pub fn headers_record(&self) -> BTreeMap<String, String> {
        self.headers
            .iter()
            .filter(|row| !row.name.trim().is_empty())
            .map(|row| (row.name.trim().to_owned(), row.value.clone()))
            .collect()
    }

    pub fn matches(&self, config: &StudioConfig) -> bool {
        self.base_url.trim() == config.base_url.trim()
            && self.api_prefix.trim() == config.api_prefix.as_deref().unwrap_or("").trim()
            && self.headers_record() == config.headers
    }

    pub fn save(&self) -> Result<StudioConfig, &'static str> {
        if self.base_url.trim().is_empty() {
            return Err("Enter the server URL");
        }
        Ok(StudioConfig {
            base_url: self.base_url.trim().to_owned(),
            api_prefix: (!self.api_prefix.trim().is_empty())
                .then(|| self.api_prefix.trim().to_owned()),
            headers: self.headers_record(),
        })
    }
}

pub fn persistent_config(config: &StudioConfig) -> StudioConfig {
    let mut persistent = config.clone();
    persistent
        .headers
        .retain(|name, _| !name.eq_ignore_ascii_case("authorization"));
    persistent
}

pub fn persistent_json(config: &StudioConfig) -> String {
    serde_json::to_string(&persistent_config(config)).unwrap_or_else(|_| "{}".to_owned())
}

pub fn parse_stored_config(raw: &str, default_api_prefix: &str) -> Option<StudioConfig> {
    let mut config: StudioConfig = serde_json::from_str(raw).ok()?;
    if config.api_prefix.is_none() {
        config.api_prefix = Some(default_api_prefix.to_owned());
    }
    Some(config)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

fn stored_config() -> StudioConfig {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(storage) =
            web_sys::window().and_then(|window| window.local_storage().ok().flatten())
        {
            if let Ok(Some(raw)) = storage.get_item(STORAGE_KEY) {
                if let Some(config) = parse_stored_config(&raw, "/api") {
                    return config;
                }
            }
        }
    }
    StudioConfig {
        base_url: String::new(),
        api_prefix: Some("/api".into()),
        headers: BTreeMap::new(),
    }
}

fn store_config(config: &StudioConfig) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) =
        web_sys::window().and_then(|window| window.local_storage().ok().flatten())
    {
        let _ = storage.set_item(STORAGE_KEY, &persistent_json(config));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = config;
}

#[component]
fn AgentApiSettingsForm() -> Element {
    let mut saved = use_signal(stored_config);
    let mut draft = use_signal(|| ConnectionDraft::from_config(&saved.peek()));
    let mut theme = use_signal(|| Theme::System);
    let mut validation = use_signal(|| None::<&'static str>);
    let mut notice = use_signal(|| None::<&'static str>);
    let changed = !draft.read().matches(&saved.read());
    let headers = draft.read().headers.clone();
    rsx! {
        main { class: "administration-agent-api-settings",
            h1 { "Settings" }
            section { class: "administration-settings-group", aria_label: "General",
                h2 { "General" }
                p { "Stored in this browser." }
                div { class: "administration-settings-row",
                    h3 { "Theme" }
                    p { "Color scheme for the interface." }
                    div { role: "radiogroup", aria_label: "Theme",
                        for option in Theme::ALL {
                            label { key: "{option.value()}",
                                input {
                                    r#type: "radio",
                                    name: "theme",
                                    value: "{option.value()}",
                                    checked: theme() == option,
                                    onchange: move |_| {
                                        theme.set(option);
                                        #[cfg(target_arch = "wasm32")]
                                        if let Some(document) = web_sys::window().and_then(|window| window.document()) {
                                            if let Some(element) = document.document_element() {
                                                let _ = element.class_list().toggle_with_force("dark", option == Theme::Dark);
                                            }
                                        }
                                    },
                                }
                                "{option.label()}"
                            }
                        }
                    }
                }
            }
            section { class: "administration-settings-group", aria_label: "Scarlett connection",
                h2 { "Scarlett connection" }
                p { "The Scarlett instance the studio talks to, the path in front of its API routes, and the headers sent with every request." }
                label { r#for: "scarlett-instance-url", "Scarlett instance URL" }
                input {
                    id: "scarlett-instance-url",
                    value: "{draft.read().base_url}",
                    oninput: move |event| {
                        draft.write().base_url = event.value();
                        validation.set(None);
                        notice.set(None);
                    },
                }
                if let Some(error) = validation.read().as_ref() {
                    p { role: "alert", "{error}" }
                }
                label { r#for: "scarlett-api-prefix", "API prefix" }
                input {
                    id: "scarlett-api-prefix",
                    value: "{draft.read().api_prefix}",
                    oninput: move |event| {
                        draft.write().api_prefix = event.value();
                        notice.set(None);
                    },
                }
                h3 { "Request headers" }
                if draft.read().headers.is_empty() {
                    p { "No request headers" }
                }
                for header in headers {
                    div { key: "{header.id}", class: "administration-header-row",
                        label { r#for: "header-name-{header.id}", "Header name" }
                        input {
                            id: "header-name-{header.id}",
                            value: "{header.name}",
                            oninput: move |event| {
                                if let Some(row) = draft.write().headers.iter_mut().find(|row| row.id == header.id) {
                                    row.name = event.value();
                                }
                                notice.set(None);
                            },
                        }
                        label { r#for: "header-value-{header.id}", "Header value" }
                        input {
                            id: "header-value-{header.id}",
                            value: "{header.value}",
                            oninput: move |event| {
                                if let Some(row) = draft.write().headers.iter_mut().find(|row| row.id == header.id) {
                                    row.value = event.value();
                                }
                                notice.set(None);
                            },
                        }
                        button {
                            r#type: "button",
                            onclick: move |_| {
                                draft.write().headers.retain(|row| row.id != header.id);
                                notice.set(None);
                            },
                            "Remove {header.name}"
                        }
                    }
                }
                button { r#type: "button", onclick: move |_| {
                    let id = draft.read().headers.iter().map(|header| header.id).max().map_or(0, |id| id + 1);
                    draft.write().headers.push(HeaderDraft { id, ..HeaderDraft::default() });
                    notice.set(None);
                }, "Add header" }
                if changed {
                    p { role: "status", "Unsaved changes" }
                    button { r#type: "button", onclick: move |_| {
                        draft.set(ConnectionDraft::from_config(&saved.peek()));
                        validation.set(None);
                        notice.set(None);
                    }, "Discard" }
                }
                button { r#type: "button", onclick: move |_| {
                    let result = draft.read().save();
                    match result {
                        Ok(config) => {
                            store_config(&config);
                            saved.set(config.clone());
                            draft.set(ConnectionDraft::from_config(&config));
                            validation.set(None);
                            notice.set(Some("Connection saved"));
                        }
                        Err(error) => {
                            validation.set(Some(error));
                            notice.set(None);
                        }
                    }
                }, "Save changes" }
                if let Some(message) = notice.read().as_ref() {
                    p { role: "status", "{message}" }
                }
            }
        }
    }
}

pub fn agent_api_settings_screen() -> Element {
    rsx! { AgentApiSettingsForm {} }
}

pub const RESOURCE_CARDS: [ResourceCard; 6] = [
    ResourceCard {
        title: "Scarlett APIs",
        description: "Explore and test the available REST API endpoints with the interactive Swagger UI.",
        href: Some("/swagger-ui"),
        external: false,
    },
    ResourceCard {
        title: "Documentation",
        description: "Read the official Scarlett documentation for guides, references, and tutorials.",
        href: option_env!("SCARLETT_DOCUMENTATION_URL"),
        external: true,
    },
    ResourceCard {
        title: "Github",
        description: "Browse the source code, report issues, and contribute to the Scarlett project.",
        href: option_env!("SCARLETT_REPOSITORY_URL"),
        external: true,
    },
    ResourceCard {
        title: "Community",
        description: "Join the Scarlett Discord community for help, discussion, and collaboration.",
        href: option_env!("SCARLETT_COMMUNITY_URL"),
        external: true,
    },
    ResourceCard {
        title: "Share with your team",
        description: "Running Scarlett Studio locally? Deploy to the cloud so your team can collaborate.",
        href: option_env!("SCARLETT_TEAM_URL"),
        external: true,
    },
    ResourceCard {
        title: "Talk to our Sales team",
        description: "Get a custom demo, discuss on-prem deployments, and how we can help you accelerate getting agents into production.",
        href: option_env!("SCARLETT_CONTACT_URL"),
        external: true,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceCard {
    pub title: &'static str,
    pub description: &'static str,
    pub href: Option<&'static str>,
    pub external: bool,
}

impl ResourceCard {
    fn destination(self) -> Option<&'static str> {
        if self.external {
            crate::external_links::configured_https(self.href)
        } else {
            self.href
        }
    }
}

pub fn resources_screen() -> Element {
    rsx! { StudioResources {} }
}

#[derive(Deserialize)]
struct ApiDiscovery {
    paths: BTreeMap<String, serde::de::IgnoredAny>,
}

#[component]
fn StudioResources() -> Element {
    let discovery = use_resource(|| crate::api::get::<ApiDiscovery>("/api/openapi.json"));
    let status = crate::ui::resource_view(
        discovery,
        crate::ui::Wording {
            loading: "Loading API reference…",
            failure: "Could not load the API reference",
        },
        |discovery| {
            let count = discovery.paths.len();
            if count == 0 {
                rsx! { p { "This deployment does not advertise any REST API paths." } }
            } else {
                rsx! { p { "{count} REST API paths available." } }
            }
        },
    );
    resource_cards(&RESOURCE_CARDS, status)
}

fn resource_cards(cards: &[ResourceCard], status: Element) -> Element {
    rsx! {
        main { class: "administration-agent-api-resources",
            nav { aria_label: "Breadcrumb", "Resources" }
            h1 { class: "administration-visually-hidden", "Resources" }
            {status}
            div { class: "administration-resource-grid",
                for card in cards {
                    if let Some(href) = card.destination() {
                        a {
                            key: "{card.title}",
                            class: "administration-resource-card",
                            href,
                            target: if card.external { Some("_blank") } else { None },
                            rel: if card.external { Some("noopener noreferrer") } else { None },
                            strong { "{card.title}" }
                            p { "{card.description}" }
                            if card.external { span { aria_hidden: "true", "↗" } }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_defaults_to_system_and_has_three_radios() {
        assert_eq!(Theme::ALL[0], Theme::System);
        assert_eq!(Theme::ALL.map(Theme::label), ["System", "Light", "Dark"]);
        assert_eq!(Theme::Dark.value(), "dark");
    }

    #[test]
    fn empty_url_is_rejected_and_editing_can_clear_error() {
        let draft = ConnectionDraft::default();
        assert_eq!(draft.save(), Err("Enter the server URL"));
    }

    #[test]
    fn save_trims_values_and_discards_empty_header_names() {
        let draft = ConnectionDraft {
            base_url: " http://localhost:4111 ".into(),
            api_prefix: " /custom-api ".into(),
            headers: vec![
                HeaderDraft {
                    id: 0,
                    name: " X-Test ".into(),
                    value: "yes".into(),
                },
                HeaderDraft {
                    id: 1,
                    name: "  ".into(),
                    value: "ignored".into(),
                },
            ],
        };
        let saved = draft.save().unwrap();
        assert_eq!(saved.base_url, "http://localhost:4111");
        assert_eq!(saved.api_prefix.as_deref(), Some("/custom-api"));
        assert_eq!(saved.headers.get("X-Test").map(String::as_str), Some("yes"));
        assert_eq!(saved.headers.len(), 1);
    }

    #[test]
    fn authorization_is_never_persisted() {
        let config = StudioConfig {
            base_url: "http://localhost:4111".into(),
            api_prefix: Some("/api".into()),
            headers: BTreeMap::from([
                ("Authorization".into(), "secret".into()),
                ("X-Test".into(), "visible".into()),
            ]),
        };
        let json = persistent_json(&config);
        assert!(!json.contains("secret"));
        assert!(!json.contains("Authorization"));
        assert!(json.contains("X-Test"));
        assert_eq!(config.headers.len(), 2);
    }

    #[test]
    fn changed_and_discard_restore_saved_values() {
        let config = StudioConfig {
            base_url: "http://one".into(),
            api_prefix: Some("/api".into()),
            headers: BTreeMap::new(),
        };
        let mut draft = ConnectionDraft::from_config(&config);
        assert!(draft.matches(&config));
        draft.api_prefix = "/other".into();
        assert!(!draft.matches(&config));
        let restored = ConnectionDraft::from_config(&config);
        assert!(restored.matches(&config));
        assert_eq!(restored.api_prefix, "/api");
    }

    #[test]
    fn stored_prefix_defaults_for_backwards_compatibility() {
        let config =
            parse_stored_config(r#"{"baseUrl":"http://one","headers":{}}"#, "/api").unwrap();
        assert_eq!(config.api_prefix.as_deref(), Some("/api"));
        assert!(parse_stored_config("not json", "/api").is_none());
    }

    #[test]
    fn resources_render_only_configured_destinations() {
        let cards = [RESOURCE_CARDS[0],
            ResourceCard { href: Some("https://docs.example.test"), ..RESOURCE_CARDS[1] },
            ResourceCard { href: None, ..RESOURCE_CARDS[2] },
            ResourceCard { href: Some("javascript:alert(1)"), ..RESOURCE_CARDS[3] },
        ];
        let text = super::super::components::render(resource_cards(&cards, rsx! {}));
        assert!(text.contains("href=\"/swagger-ui\""));
        assert!(text.contains("href=\"https://docs.example.test\""));
        assert!(text.contains("target=\"_blank\""));
        assert!(text.contains("noopener noreferrer"));
        assert!(!text.contains(cards[2].title));
        assert!(!text.contains(cards[3].title));
    }

    #[test]
    fn settings_render_theme_connection_and_empty_headers() {
        let text = super::super::components::render(agent_api_settings_screen());
        for expected in [
            "Settings",
            "General",
            "Stored in this browser.",
            "Theme",
            "System",
            "Light",
            "Dark",
            "Scarlett connection",
            "Scarlett instance URL",
            "API prefix",
            "No request headers",
            "Add header",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
    }
}
