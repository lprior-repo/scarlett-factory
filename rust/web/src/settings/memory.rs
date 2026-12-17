use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    ErrorNotice, Route,
    api::{self, encode},
};

const OM_CONFIG: &str = "/web/config/om";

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

fn attachment_label(value: &Value) -> String {
    match value {
        Value::Bool(true) => "On".into(),
        Value::Bool(false) => "Off".into(),
        Value::String(mode) if mode == "auto" => "Auto".into(),
        Value::Array(patterns) if patterns.iter().all(Value::is_string) => {
            let names: Vec<_> = patterns.iter().filter_map(Value::as_str).collect();
            if names.is_empty() {
                "Off".into()
            } else {
                names.join(", ")
            }
        }
        _ => "Unknown".into(),
    }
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

fn role_lines(role: &RoleConfig) -> [(&'static str, &str); 4] {
    [
        ("Configured", &role.model),
        ("Effective model", &role.effective_model_id),
        ("Source", &role.effective_model_source),
        ("Provider status", &role.provider_status),
    ]
}

#[component]
pub(super) fn MemorySettings(project_id: String) -> Element {
    rsx! {
        section { class: "settings-group memory", "aria-labelledby": "settings-memory",
            h1 { id: "settings-memory", "Memory" }
            p { class: "muted", "View observational memory settings for your account and this factory." }
            Link { to: Route::Settings { project_id: project_id.clone(), section: "models".into() },
                "Open Models settings"
            }
            MemoryScopeCard { title: "Personal", url: OM_CONFIG.to_owned() }
            MemoryScopeCard {
                key: "{project_id}",
                title: "This factory",
                url: format!("{OM_CONFIG}?factoryId={}", encode(&project_id)),
            }
        }
    }
}

#[component]
fn MemoryScopeCard(title: &'static str, url: String) -> Element {
    let state = use_resource(use_reactive!(|url| async move {
        api::get::<ConfigResponse>(&url).await
    }));
    let section = match &*state.read() {
        Some(Ok(card)) => scope_card_body(title, &card.config),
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

fn scope_card_body(title: &'static str, config: &OmConfig) -> Element {
    let credentials_missing = config.observer.provider_status != "available"
        || config.reflector.provider_status != "available";
    let role_rows: [(&str, &RoleConfig); 2] = [
        ("Observer", &config.observer),
        ("Reflector", &config.reflector),
    ];
    rsx! {
        h2 { "{title}" }
        if credentials_missing {
            p { class: "warning", role: "status", "A memory model provider is unavailable." }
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
        p { "Observe attachments: {attachment_label(&config.observe_attachments)}" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
                "observationThreshold": 30000.5,
                "reflectionThreshold": 40000,
                "observeAttachments": observe
            }
        })
    }

    #[test]
    fn native_config_payload_deserializes() {
        let parsed: ConfigResponse = serde_json::from_value(config_json(json!("auto"))).unwrap();
        assert_eq!(parsed.config.observation_threshold, 30_000.5);
        assert_eq!(parsed.config.observe_attachments, json!("auto"));
        assert_eq!(parsed.config.observer.provider_status, "unavailable");
    }

    #[test]
    fn labels_show_configured_attachment_mode() {
        assert_eq!(attachment_label(&json!(true)), "On");
        assert_eq!(attachment_label(&json!(false)), "Off");
        assert_eq!(attachment_label(&json!("auto")), "Auto");
        assert_eq!(
            attachment_label(&json!(["image/*", "application/pdf"])),
            "image/*, application/pdf"
        );
        assert_eq!(attachment_label(&json!([])), "Off");
        assert_eq!(attachment_label(&json!("bogus")), "Unknown");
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
