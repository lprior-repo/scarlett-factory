use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    api::{self, ApiError, encode},
    shell::ErrorNotice,
    ui::EmptyState,
};

const OM_CONFIG: &str = "/web/config/om";
const MODEL_CATALOG: &str = "/web/config/models";
const PROVIDERS: &str = "/web/config/providers";
const ATTACHMENTS_ROUTE: &str = "/web/config/om/observe-attachments";
const OBSERVATION_FLOOR: u64 = 2000;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct OmConfig {
    observer: RoleConfig,
    reflector: RoleConfig,
    observation_threshold: u64,
    reflection_threshold: u64,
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
    #[serde(default, rename = "modelName")]
    model_name: Option<String>,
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
    editing_ready: bool,
    editing_note: Option<String>,
}

#[derive(Clone, PartialEq)]
struct Choice {
    value: String,
    label: String,
}

impl Choice {
    fn new(value: &str, label: &str) -> Self {
        Self {
            value: value.to_owned(),
            label: label.to_owned(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelPatch {
    factory_id: Option<String>,
    model_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThresholdPatch {
    factory_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observation_threshold: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reflection_threshold: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentsPatch {
    factory_id: Option<String>,
    value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttachmentChoice {
    Auto,
    Always,
    Never,
}

impl AttachmentChoice {
    const ALL: [Self; 3] = [Self::Auto, Self::Always, Self::Never];

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Always => "Always observe",
            Self::Never => "Never observe",
        }
    }

    fn wire(self) -> Value {
        match self {
            Self::Auto => json!("auto"),
            Self::Always => json!(true),
            Self::Never => json!(false),
        }
    }
}

fn attachment_choice(value: &Value) -> AttachmentChoice {
    match value {
        Value::Bool(true) => AttachmentChoice::Always,
        Value::Bool(false) => AttachmentChoice::Never,
        _ => AttachmentChoice::Auto,
    }
}

fn models_unavailable(gate: &GateState) -> bool {
    let provider_connected = gate.providers.iter().any(|p| p.source != "none");
    let model_usable = gate.models.iter().any(|m| m.has_api_key == Some(true));
    !provider_connected && !model_usable
}

fn format_tokens(value: u64) -> String {
    let digits = format!("{value}");
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && (bytes.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(*byte as char);
    }
    out
}

fn observation_threshold(value: &str) -> Result<u64, &'static str> {
    match value.trim().parse::<u64>() {
        Ok(tokens) if tokens > OBSERVATION_FLOOR => Ok(tokens),
        _ => Err("Enter a whole number of tokens above 2,000."),
    }
}

fn reflection_threshold(value: &str) -> Result<u64, &'static str> {
    match value.trim().parse::<u64>() {
        Ok(tokens) if tokens > 0 => Ok(tokens),
        _ => Err("Enter a positive whole number of tokens."),
    }
}

fn attachment_key(value: &Value) -> String {
    match value {
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) if text.as_str() == "auto" => "auto".to_owned(),
        _ => "custom".to_owned(),
    }
}

fn model_choices(current: &str, models: &[CatalogModel]) -> Vec<Choice> {
    let mut choices = vec![Choice::new("auto", "Auto (factory default)")];
    choices.extend(
        models
            .iter()
            .map(|model| Choice::new(&model.id, model.model_name.as_deref().unwrap_or(&model.id))),
    );
    if current != "auto" && !models.iter().any(|model| model.id == current) {
        choices.push(Choice::new(current, current));
    }
    choices
}

fn card_state(config: OmConfig) -> CardState {
    let editing_ready = attachment_key(&config.observe_attachments) != "custom";
    let editing_note = if editing_ready {
        None
    } else {
        Some(
            "Observe attachments is set to a custom MIME list; choose a preset to replace it."
                .to_owned(),
        )
    };
    CardState {
        config,
        editing_ready,
        editing_note,
    }
}

async fn load_card(url: &str) -> Result<CardState, ApiError> {
    let loaded = api::get::<ConfigResponse>(url).await?.config;
    Ok(card_state(loaded))
}

async fn put_config(path: &str, body: &impl Serialize) -> Result<OmConfig, String> {
    let saved: SaveResponse = api::put(path, body)
        .await
        .map_err(|error| error.to_string())?;
    if saved.ok {
        Ok(saved.config)
    } else {
        Err("Factory did not confirm the memory setting.".to_owned())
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
                    a { href: "/dioxus/factories/{project_id}/settings/models", "Open Models settings" }
                }),
            }
        },
        Some(Ok(state)) => rsx! {
            MemoryScopeCard {
                title: "Personal",
                url: OM_CONFIG.to_owned(),
                factory_id: Option::<String>::None,
                models: state.models.clone(),
            }
            MemoryScopeCard {
                title: "This factory",
                url: format!("{OM_CONFIG}?factoryId={}", encode(&project_id)),
                factory_id: Some(project_id.clone()),
                models: state.models.clone(),
            }
        },
        Some(Err(error)) => rsx! {
            p { class: "error", role: "alert", "Model catalog unavailable: {error}" }
            MemoryScopeCard {
                title: "Personal",
                url: OM_CONFIG.to_owned(),
                factory_id: Option::<String>::None,
                models: Vec::new(),
            }
            MemoryScopeCard {
                title: "This factory",
                url: format!("{OM_CONFIG}?factoryId={}", encode(&project_id)),
                factory_id: Some(project_id.clone()),
                models: Vec::new(),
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
fn MemoryScopeCard(
    title: &'static str,
    url: String,
    factory_id: Option<String>,
    models: Vec<CatalogModel>,
) -> Element {
    let reload = use_signal(|| 0_u32);
    let failure = use_signal(|| None::<String>);
    let state = use_resource(use_reactive!(|(url, reload)| async move {
        let _epoch = reload();
        load_card(&url).await
    }));
    let section = match &*state.read() {
        Some(Ok(card)) => rsx! {
            ScopeCardBody {
                title,
                card: card.clone(),
                factory_id: factory_id.clone(),
                models: models.clone(),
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
    models: Vec<CatalogModel>,
    reload: Signal<u32>,
    failure: Signal<Option<String>>,
) -> Element {
    let scope = if factory_id.is_some() {
        "factory"
    } else {
        "personal"
    };
    let config = card.config.clone();
    let ready = card.editing_ready;
    let note = card.editing_note.clone();
    let saved_observation = config.observation_threshold;
    let saved_reflection = config.reflection_threshold;
    let mut observation = use_signal(|| config.observation_threshold.to_string());
    let mut reflection = use_signal(|| config.reflection_threshold.to_string());
    let observer_model = use_signal(|| config.observer.model.clone());
    let reflector_model = use_signal(|| config.reflector.model.clone());
    let credentials_missing = config.observer.provider_status != "available"
        || config.reflector.provider_status != "available";
    let observation_check = observation_threshold(&observation.peek());
    let reflection_check = reflection_threshold(&reflection.peek());
    let can_save = observation_check.is_ok() && reflection_check.is_ok();
    let thresholds_route = format!("{OM_CONFIG}/thresholds");
    rsx! {
        h2 { "{title}" }
        if credentials_missing {
            p { class: "warning", role: "status",
                "Model provider credentials are unavailable; effective models may fall back to defaults."
            }
        }
        RoleModelField {
            label: "Observer model",
            current: config.observer.model.clone(),
            effective: config.observer.effective_model_id.clone(),
            source: config.observer.effective_model_source.clone(),
            status: config.observer.provider_status.clone(),
            selected: observer_model,
            models: models.clone(),
            ready,
            route: "observer",
            factory_id: factory_id.clone(),
            reload,
            failure,
        }
        RoleModelField {
            label: "Reflector model",
            current: config.reflector.model.clone(),
            effective: config.reflector.effective_model_id.clone(),
            source: config.reflector.effective_model_source.clone(),
            status: config.reflector.provider_status.clone(),
            selected: reflector_model,
            models,
            ready,
            route: "reflector",
            factory_id: factory_id.clone(),
            reload,
            failure,
        }
        h3 { "Token thresholds" }
        label { r#for: "memory-{scope}-observation-threshold", "Observation threshold" }
        input {
            id: "memory-{scope}-observation-threshold",
            r#type: "number",
            min: "{OBSERVATION_FLOOR + 1}",
            step: "1",
            value: "{observation()}",
            disabled: !ready,
            "aria-invalid": if observation_check.is_err() { "true" } else { "false" },
            oninput: move |event| {
                observation.set(event.value());
                failure.set(None);
            },
        }
        p { class: "muted", "Saved: {format_tokens(saved_observation)} tokens" }
        if let Err(message) = observation_check {
            p { class: "error", role: "alert", "{message}" }
        }
        label { r#for: "memory-{scope}-reflection-threshold", "Reflection threshold" }
        input {
            id: "memory-{scope}-reflection-threshold",
            r#type: "number",
            min: "1",
            step: "1",
            value: "{reflection()}",
            disabled: !ready,
            "aria-invalid": if reflection_check.is_err() { "true" } else { "false" },
            oninput: move |event| {
                reflection.set(event.value());
                failure.set(None);
            },
        }
        p { class: "muted", "Saved: {format_tokens(saved_reflection)} tokens" }
        if let Err(message) = reflection_check {
            p { class: "error", role: "alert", "{message}" }
        }
        button {
            r#type: "button",
            disabled: !ready || !can_save,
            onclick: move |_| {
                let patch = ThresholdPatch {
                    factory_id: factory_id.clone(),
                    observation_threshold: observation_threshold(&observation.peek())
                        .ok()
                        .filter(|tokens| *tokens != saved_observation),
                    reflection_threshold: reflection_threshold(&reflection.peek())
                        .ok()
                        .filter(|tokens| *tokens != saved_reflection),
                };
                let thresholds_route = thresholds_route.clone();
                let mut reload = reload;
                let mut failure = failure;
                spawn(async move {
                    failure.set(None);
                    match put_config(&thresholds_route, &patch).await {
                        Ok(updated) => {
                            observation.set(updated.observation_threshold.to_string());
                            reflection.set(updated.reflection_threshold.to_string());
                            reload.set(reload() + 1);
                        }
                        Err(message) => failure.set(Some(message)),
                    }
                });
            },
            "Save thresholds"
        }
        h3 { "Attachments" }
        p { class: "muted", "Whether observational memory reads files attached to messages." }
        div { class: "memory-attachments",
            span { "Observe attachments" }
            div { role: "group", "aria-label": "Observe attachments",
                for choice in AttachmentChoice::ALL {
                    AttachmentButton {
                        choice,
                        current: attachment_choice(&config.observe_attachments),
                        ready: ready || attachment_key(&config.observe_attachments) == "custom",
                        factory_id: factory_id.clone(),
                        reload,
                        failure,
                    }
                }
            }
            if attachment_key(&config.observe_attachments) == "custom" {
                p { class: "muted", "Saved patterns: {config.observe_attachments}" }
            }
        }
        if let Some(message) = failure() {
            p { class: "error", role: "alert", "{message}" }
        }
        if !ready {
            if let Some(note) = &note {
                p { class: "muted", "Editing unavailable: {note}" }
            }
        }
    }
}

#[component]
fn RoleModelField(
    label: &'static str,
    current: String,
    effective: String,
    source: String,
    status: String,
    selected: Signal<String>,
    models: Vec<CatalogModel>,
    ready: bool,
    route: &'static str,
    factory_id: Option<String>,
    reload: Signal<u32>,
    failure: Signal<Option<String>>,
) -> Element {
    let scope = if factory_id.is_some() {
        "factory"
    } else {
        "personal"
    };
    let model_route = format!("{OM_CONFIG}/{route}/model");
    let choices = model_choices(&current, &models);
    let unchanged = selected() == current;
    rsx! {
        div { class: "memory-role-field",
            label { r#for: "memory-{scope}-{route}-model", "{label}" }
            select {
                id: "memory-{scope}-{route}-model",
                disabled: !ready,
                onchange: move |event| selected.set(event.value()),
                for choice in choices {
                    option {
                        key: "{choice.value}",
                        value: "{choice.value}",
                        selected: selected() == choice.value,
                        "{choice.label}"
                    }
                }
            }
            dl { class: "memory-role-info",
                dt { "Effective model" }
                dd { "{effective}" }
                dt { "Model source" }
                dd { "{source}" }
                dt { "Provider status" }
                dd { "{status}" }
            }
            button {
                r#type: "button",
                disabled: !ready || unchanged,
                onclick: move |_| {
                    let patch = ModelPatch {
                        factory_id: factory_id.clone(),
                        model_id: selected.peek().to_string(),
                    };
                    let model_route = model_route.clone();
                    let mut reload = reload;
                    let mut failure = failure;
                    spawn(async move {
                        failure.set(None);
                        match put_config(&model_route, &patch).await {
                            Ok(_) => reload.set(reload() + 1),
                            Err(message) => failure.set(Some(message)),
                        }
                    });
                },
                "Save model"
            }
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
        let patch = AttachmentsPatch {
            factory_id: factory_id.clone(),
            value: choice.wire(),
        };
        let mut reload = reload;
        let mut failure = failure;
        spawn(async move {
            failure.set(None);
            match put_config(ATTACHMENTS_ROUTE, &patch).await {
                Ok(_) => reload.set(reload() + 1),
                Err(message) => failure.set(Some(message)),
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

    fn model(id: &str, name: &str, key: bool) -> CatalogModel {
        CatalogModel {
            id: id.to_owned(),
            model_name: Some(name.to_owned()),
            has_api_key: Some(key),
        }
    }

    #[test]
    fn native_config_payload_deserializes() {
        let parsed: ConfigResponse = serde_json::from_value(config_json(json!("auto"))).unwrap();
        assert_eq!(parsed.config.observation_threshold, 30_000);
        assert_eq!(parsed.config.reflection_threshold, 40_000);
        assert_eq!(parsed.config.observe_attachments, json!("auto"));
        assert_eq!(parsed.config.observer.provider_status, "unavailable");
    }

    #[test]
    fn card_state_is_ready_for_presets_and_locked_for_custom_lists() {
        let auto = serde_json::from_value::<ConfigResponse>(config_json(json!("auto")))
            .unwrap()
            .config;
        let ready = card_state(auto);
        assert!(ready.editing_ready);
        assert_eq!(ready.editing_note, None);

        let custom = serde_json::from_value::<ConfigResponse>(config_json(json!(["image/*"])))
            .unwrap()
            .config;
        let locked = card_state(custom.clone());
        assert!(!locked.editing_ready);
        assert!(locked.editing_note.is_some());
        assert_eq!(locked.config.observe_attachments, json!(["image/*"]));
        assert_eq!(attachment_key(&locked.config.observe_attachments), "custom");
    }

    #[test]
    fn saving_thresholds_sends_only_thresholds() {
        let patch = ThresholdPatch {
            factory_id: Some("f1".to_owned()),
            observation_threshold: Some(30_000),
            reflection_threshold: None,
        };
        let body = serde_json::to_value(&patch).unwrap();
        assert_eq!(
            body,
            json!({"factoryId": "f1", "observationThreshold": 30_000})
        );
        assert!(body.get("observeAttachments").is_none());
        assert!(body.get("value").is_none());
    }

    #[test]
    fn attachment_choice_matches_oracle_semantics() {
        assert_eq!(attachment_choice(&json!(true)), AttachmentChoice::Always);
        assert_eq!(attachment_choice(&json!(false)), AttachmentChoice::Never);
        assert_eq!(attachment_choice(&json!("auto")), AttachmentChoice::Auto);
        assert_eq!(attachment_choice(&json!("on")), AttachmentChoice::Auto);
        assert_eq!(
            attachment_choice(&json!(["image/*"])),
            AttachmentChoice::Auto
        );
        assert_eq!(AttachmentChoice::Always.wire(), json!(true));
        assert_eq!(AttachmentChoice::Never.wire(), json!(false));
        assert_eq!(AttachmentChoice::Auto.wire(), json!("auto"));
        assert_eq!(attachment_key(&json!(true)), "true");
        assert_eq!(attachment_key(&json!(false)), "false");
        assert_eq!(attachment_key(&json!("auto")), "auto");
        assert_eq!(attachment_key(&json!(["image/*"])), "custom");
    }

    #[test]
    fn gate_requires_no_connected_provider_and_no_usable_model() {
        let none = vec![ProviderProbe {
            source: "none".to_owned(),
        }];
        let empty_models: Vec<CatalogModel> = vec![];
        let keyless = vec![model("m", "m", false)];
        let gated = GateState {
            models: empty_models.clone(),
            providers: none.clone(),
        };
        assert!(models_unavailable(&gated));
        let keyless_gated = GateState {
            models: keyless,
            providers: none.clone(),
        };
        assert!(models_unavailable(&keyless_gated));
        let connected = GateState {
            models: vec![model("m", "m", true)],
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
        assert_eq!(format_tokens(30_000), "30,000");
        assert_eq!(format_tokens(40_000), "40,000");
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(1_234_567), "1,234,567");
    }

    #[test]
    fn observation_threshold_enforces_floor() {
        assert_eq!(observation_threshold("2001"), Ok(2001));
        assert_eq!(observation_threshold("30000"), Ok(30_000));
        assert!(observation_threshold("2000").is_err());
        assert!(observation_threshold("0").is_err());
        assert!(observation_threshold("abc").is_err());
        assert!(observation_threshold("-5").is_err());
    }

    #[test]
    fn reflection_threshold_enforces_positive() {
        assert_eq!(reflection_threshold("1"), Ok(1));
        assert_eq!(reflection_threshold("40000"), Ok(40_000));
        assert!(reflection_threshold("0").is_err());
        assert!(reflection_threshold("abc").is_err());
    }

    #[test]
    fn model_choices_include_auto_catalog_and_current_fallback() {
        let models = vec![model("a/x", "x", true), model("b/y", "y", true)];
        let choices = model_choices("auto", &models);
        assert_eq!(choices[0].value, "auto");
        assert_eq!(choices[1].value, "a/x");
        assert_eq!(choices[1].label, "x");
        assert_eq!(choices.len(), 3);
        let with_unknown = model_choices("zz/z", &models);
        assert_eq!(with_unknown.last().unwrap().value, "zz/z");
        let with_known = model_choices("a/x", &models);
        assert_eq!(with_known.iter().filter(|c| c.value == "a/x").count(), 1);
    }
}
