use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    ErrorNotice,
    api::{self, ApiError, encode},
    ui::EmptyState,
};

const OM_CONFIG: &str = "/web/config/om";
const MODEL_CATALOG: &str = "/web/config/models";
const PROVIDERS: &str = "/web/config/providers";
const ATTACHMENTS_ROUTE: &str = "/web/config/om/observe-attachments";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct OmConfig {
    observer: RoleConfig,
    reflector: RoleConfig,
    observation_threshold: f64,
    reflection_threshold: f64,
    observe_attachments: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RoleConfig {
    model: String,
    effective_model_id: String,
    effective_model_source: String,
    provider_status: String,
}

#[derive(Deserialize)]
struct ConfigResponse {
    config: OmConfig,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct SaveResponse {
    ok: bool,
    config: OmConfig,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    has_api_key: Option<bool>,
}

#[derive(Deserialize)]
struct CatalogResponse {
    models: Vec<CatalogModel>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ProviderProbe {
    source: String,
}

#[derive(Deserialize)]
struct ProvidersResponse {
    providers: Vec<ProviderProbe>,
}

struct GateState {
    models: Vec<CatalogModel>,
    providers: Vec<ProviderProbe>,
}

#[derive(Clone, PartialEq)]
struct CardState {
    config: OmConfig,
    attachments_ready: bool,
    attachments_note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttachmentChoice {
    Auto,
    On,
    Off,
}

impl AttachmentChoice {
    const ALL: [Self; 3] = [Self::Auto, Self::On, Self::Off];

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::On => "On",
            Self::Off => "Off",
        }
    }

    fn wire(self) -> Value {
        match self {
            Self::Auto => json!("auto"),
            Self::On => json!(true),
            Self::Off => json!(false),
        }
    }
}

fn attachment_choice(value: &Value) -> AttachmentChoice {
    match value {
        Value::Bool(true) => AttachmentChoice::On,
        Value::Bool(false) => AttachmentChoice::Off,
        _ => AttachmentChoice::Auto,
    }
}

fn models_unavailable(gate: &GateState) -> bool {
    let provider_connected = gate.providers.iter().any(|p| p.source != "none");
    let model_usable = gate.models.iter().any(|m| m.has_api_key == Some(true));
    !provider_connected && !model_usable
}

fn format_tokens(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1.0e15 {
        let digits = format!("{}", value as i64);
        let bytes = digits.as_bytes();
        let mut out = String::with_capacity(digits.len() + digits.len() / 3);
        for (index, byte) in bytes.iter().enumerate() {
            if index > 0 && (bytes.len() - index) % 3 == 0 {
                out.push(',');
            }
            out.push(*byte as char);
        }
        out
    } else {
        format!("{value}")
    }
}

fn role_lines(role: &RoleConfig) -> [(&'static str, String); 3] {
    [
        ("Configured", role.model.clone()),
        ("Effective model", role.effective_model_id.clone()),
        ("Provider status", role.provider_status.clone()),
    ]
}

async fn load_card(url: &str, factory_id: Option<&str>) -> Result<CardState, ApiError> {
    let loaded = api::get::<ConfigResponse>(url).await?.config;
    let wire = attachment_choice(&loaded.observe_attachments).wire();
    let mut body = json!({ "value": wire });
    if let Some(factory) = factory_id {
        body["factoryId"] = json!(factory);
    }
    match api::put::<SaveResponse>(ATTACHMENTS_ROUTE, &body).await {
        Ok(saved) if saved.ok => Ok(CardState {
            config: saved.config,
            attachments_ready: true,
            attachments_note: None,
        }),
        Ok(_) => Ok(CardState {
            config: loaded,
            attachments_ready: false,
            attachments_note: Some("Factory did not confirm the memory setting.".to_owned()),
        }),
        Err(error) => Ok(CardState {
            config: loaded,
            attachments_ready: false,
            attachments_note: Some(error.to_string()),
        }),
    }
}

#[component]
pub(super) fn MemorySettings(project_id: String) -> Element {
    let gate = use_resource(use_reactive!(|project_id| async move {
        let catalog = api::get::<CatalogResponse>(&format!(
            "{MODEL_CATALOG}?factoryId={}",
            encode(&project_id)
        ))
        .await?;
        let providers = api::get::<ProvidersResponse>(PROVIDERS).await?;
        Ok::<GateState, ApiError>(GateState {
            models: catalog.models,
            providers: providers.providers,
        })
    }));
    let body = match &*gate.read() {
        Some(Ok(state)) if models_unavailable(state) => rsx! {
            EmptyState {
                title: "No models configured".to_owned(),
                description: Some("Observational memory needs a connected model provider before it can be configured.".to_owned()),
                child: Some(rsx! {
                    a { href: "/factories/{project_id}/settings/models", "Open Models settings" }
                }),
            }
        },
        Some(Ok(_)) => rsx! {
            MemoryScopeCard {
                title: "Personal",
                url: OM_CONFIG.to_owned(),
                factory_id: Option::<String>::None,
            }
            MemoryScopeCard {
                title: "This factory",
                url: format!("{OM_CONFIG}?factoryId={}", encode(&project_id)),
                factory_id: Some(project_id.clone()),
            }
        },
        Some(Err(error)) => rsx! {
            p { class: "error", role: "alert", "Model catalog unavailable: {error}" }
            MemoryScopeCard {
                title: "Personal",
                url: OM_CONFIG.to_owned(),
                factory_id: Option::<String>::None,
            }
            MemoryScopeCard {
                title: "This factory",
                url: format!("{OM_CONFIG}?factoryId={}", encode(&project_id)),
                factory_id: Some(project_id.clone()),
            }
        },
        None => rsx! { p { role: "status", class: "muted", "Loading memory settings…" } },
    };
    rsx! {
        section { class: "settings-group memory", "aria-labelledby": "settings-memory",
            h1 { id: "settings-memory", "Memory" }
            p { class: "muted", "Observational memory settings for this factory." }
            {body}
        }
    }
}

#[component]
fn MemoryScopeCard(title: &'static str, url: String, factory_id: Option<String>) -> Element {
    let reload = use_signal(|| 0_u32);
    let failure = use_signal(|| None::<String>);
    let factory_for_load = factory_id.clone();
    let state = use_resource(use_reactive!(|(url, factory_for_load, reload)| async move {
        let _epoch = reload();
        load_card(&url, factory_for_load.as_deref()).await
    }));
    let section = match &*state.read() {
        Some(Ok(card)) => rsx! {
            ScopeCardBody {
                title,
                card: card.clone(),
                factory_id: factory_id.clone(),
                reload,
                failure,
            }
        },
        Some(Err(error)) => rsx! {
            h2 { "{title}" }
            ErrorNotice { message: error.to_string() }
        },
        None => rsx! {
            h2 { "{title}" }
            p { role: "status", class: "muted", "Loading memory settings…" }
        },
    };
    rsx! { div { class: "memory-card", {section} } }
}

#[component]
fn ScopeCardBody(
    title: &'static str,
    card: CardState,
    factory_id: Option<String>,
    reload: Signal<u32>,
    failure: Signal<Option<String>>,
) -> Element {
    let config = &card.config;
    let credentials_missing = config.observer.provider_status != "available"
        || config.reflector.provider_status != "available";
    let role_rows: [(&str, &RoleConfig); 2] = [
        ("Observer", &config.observer),
        ("Reflector", &config.reflector),
    ];
    rsx! {
        h2 { "{title}" }
        if credentials_missing {
            p { class: "warning", role: "status",
                "Model provider credentials are unavailable; effective models may fall back to defaults."
            }
        }
        dl { class: "memory-roles",
            for (role_name, role) in role_rows {
                dt { "{role_name}" }
                dd {
                    for (label, value) in role_lines(role) {
                        span { class: "memory-role-row", "{label}: {value}" }
                    }
                }
            }
            dt { "Observation threshold" }
            dd { "{format_tokens(config.observation_threshold)} tokens" }
            dt { "Reflection threshold" }
            dd { "{format_tokens(config.reflection_threshold)} tokens" }
        }
        div { class: "memory-attachments",
            span { "Observe attachments" }
            div { role: "group", "aria-label": "Observe attachments",
                for choice in AttachmentChoice::ALL {
                    AttachmentButton {
                        choice,
                        current: attachment_choice(&config.observe_attachments),
                        ready: card.attachments_ready,
                        factory_id: factory_id.clone(),
                        reload,
                        failure,
                    }
                }
            }
            if let Some(note) = &card.attachments_note {
                p { class: "muted", "Editing unavailable: {note}" }
            }
        }
        if let Some(message) = failure() {
            p { class: "error", role: "alert", "{message}" }
        }
        p { class: "muted",
            "Role model and threshold edits require native routes that are not mounted yet."
        }
    }
}

#[component]
fn AttachmentButton(
    choice: AttachmentChoice,
    current: AttachmentChoice,
    ready: bool,
    factory_id: Option<String>,
    reload: Signal<u32>,
    failure: Signal<Option<String>>,
) -> Element {
    let selected = current == choice;
    let onclick = move |_| {
        let value = choice.wire();
        let factory_id = factory_id.clone();
        let mut reload = reload;
        let mut failure = failure;
        spawn(async move {
            let mut body = json!({ "value": value });
            if let Some(factory) = factory_id {
                body["factoryId"] = json!(factory);
            }
            match api::put::<SaveResponse>(ATTACHMENTS_ROUTE, &body).await {
                Ok(saved) if saved.ok => reload.set(reload() + 1),
                Ok(_) => failure.set(Some("Factory did not confirm the memory setting.".to_owned())),
                Err(error) => failure.set(Some(error.to_string())),
            }
        });
    };
    rsx! {
        button {
            r#type: "button",
            disabled: !ready,
            "aria-pressed": "{selected}",
            onclick,
            "{choice.label()}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_json(observe: Value) -> Value {
        json!({
            "config": {
                "observer": {
                    "model": "auto",
                    "effectiveModelId": "gpt-5",
                    "effectiveModelSource": "configured-default",
                    "providerStatus": "unavailable"
                },
                "reflector": {
                    "model": "auto",
                    "effectiveModelId": "gpt-5",
                    "effectiveModelSource": "configured-default",
                    "providerStatus": "unavailable"
                },
                "observationThreshold": 30000,
                "reflectionThreshold": 40000,
                "observeAttachments": observe
            }
        })
    }

    #[test]
    fn native_config_payload_deserializes() {
        let parsed: ConfigResponse = serde_json::from_value(config_json(json!("auto"))).unwrap();
        assert_eq!(parsed.config.observation_threshold, 30_000.0);
        assert_eq!(parsed.config.observe_attachments, json!("auto"));
        assert_eq!(parsed.config.observer.provider_status, "unavailable");
    }

    #[test]
    fn attachment_choice_matches_oracle_semantics() {
        assert_eq!(attachment_choice(&json!(true)), AttachmentChoice::On);
        assert_eq!(attachment_choice(&json!(false)), AttachmentChoice::Off);
        assert_eq!(attachment_choice(&json!("auto")), AttachmentChoice::Auto);
        assert_eq!(attachment_choice(&json!("on")), AttachmentChoice::Auto);
        assert_eq!(
            attachment_choice(&json!(["image/*"])),
            AttachmentChoice::Auto
        );
        assert_eq!(AttachmentChoice::On.wire(), json!(true));
        assert_eq!(AttachmentChoice::Off.wire(), json!(false));
        assert_eq!(AttachmentChoice::Auto.wire(), json!("auto"));
    }

    #[test]
    fn gate_requires_no_connected_provider_and_no_usable_model() {
        let none = vec![ProviderProbe {
            source: "none".to_owned(),
        }];
        let empty_models: Vec<CatalogModel> = vec![];
        let keyless = vec![CatalogModel {
            id: "m".to_owned(),
            has_api_key: Some(false),
        }];
        let gated = GateState {
            models: empty_models.clone(),
            providers: none.clone(),
        };
        assert!(models_unavailable(&gated));
        let keyless_gated = GateState { models: keyless, providers: none.clone() };
        assert!(models_unavailable(&keyless_gated));
        let connected = GateState {
            models: vec![CatalogModel {
                id: "m".to_owned(),
                has_api_key: Some(true),
            }],
            providers: vec![ProviderProbe {
                source: "env".to_owned(),
            }],
        };
        assert!(!models_unavailable(&connected));
        let provider_connected_only = GateState {
            models: empty_models,
            providers: vec![ProviderProbe {
                source: "env".to_owned(),
            }],
        };
        assert!(!models_unavailable(&provider_connected_only));
    }

    #[test]
    fn tokens_format_with_thousands_separators() {
        assert_eq!(format_tokens(30_000.0), "30,000");
        assert_eq!(format_tokens(40_000.0), "40,000");
        assert_eq!(format_tokens(0.0), "0");
        assert_eq!(format_tokens(1_234_567.0), "1,234,567");
        assert_eq!(format_tokens(2001.5), "2001.5");
    }
}
