use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{self, ApiError, encode};

const OM_CONFIG: &str = "/web/config/om";
const MODEL_CATALOG: &str = "/web/config/models";
const OBSERVATION_FLOOR: u64 = 2_000;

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

#[derive(Deserialize)]
struct SaveResponse {
    ok: bool,
    config: OmConfig,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct CatalogModel {
    id: String,
    #[serde(default, rename = "modelName")]
    model_name: Option<String>,
}

#[derive(Deserialize)]
struct CatalogResponse {
    models: Vec<CatalogModel>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_id: Option<String>,
    model_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThresholdPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observation_threshold: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reflection_threshold: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_id: Option<String>,
    value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Personal,
    Factory,
}

impl Scope {
    fn key(self, project_id: &str) -> String {
        match self {
            Self::Personal => "personal".to_owned(),
            Self::Factory => format!("factory:{project_id}"),
        }
    }

    fn factory_id(self, project_id: &str) -> Option<String> {
        match self {
            Self::Personal => None,
            Self::Factory => Some(project_id.to_owned()),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Personal => "Personal",
            Self::Factory => "This factory",
        }
    }

    fn config_url(self, project_id: &str) -> String {
        match self.factory_id(project_id) {
            Some(factory_id) => format!("{OM_CONFIG}?factoryId={}", encode(&factory_id)),
            None => OM_CONFIG.to_owned(),
        }
    }

    fn catalog_url(self, project_id: &str) -> String {
        match self.factory_id(project_id) {
            Some(factory_id) => format!("{MODEL_CATALOG}?factoryId={}", encode(&factory_id)),
            None => format!("{MODEL_CATALOG}?scope=user"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Observer,
    Reflector,
}

impl Role {
    fn key(self) -> &'static str {
        match self {
            Self::Observer => "observer",
            Self::Reflector => "reflector",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Observer => "Observer model",
            Self::Reflector => "Reflector model",
        }
    }

    fn saved(self, config: &OmConfig) -> &RoleConfig {
        match self {
            Self::Observer => &config.observer,
            Self::Reflector => &config.reflector,
        }
    }

    fn model_path(self) -> String {
        format!("{OM_CONFIG}/{}/model", self.key())
    }
}

fn observation_threshold(value: &str) -> Result<f64, &'static str> {
    match value.trim().parse::<f64>() {
        Ok(tokens) if tokens.is_finite() && (tokens + 0.5).floor() > OBSERVATION_FLOOR as f64 => {
            Ok(tokens)
        }
        _ => Err("Enter a token count that rounds above 2000."),
    }
}

fn reflection_threshold(value: &str) -> Result<f64, &'static str> {
    match value.trim().parse::<f64>() {
        Ok(tokens) if tokens.is_finite() && (tokens + 0.5).floor() > 0.0 => Ok(tokens),
        _ => Err("Enter a positive token count that rounds to at least one."),
    }
}

fn threshold_changed(tokens: f64, saved: f64) -> bool {
    (tokens + 0.5).floor() != (saved + 0.5).floor()
}

fn threshold_input(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

fn attachment_choices() -> Vec<Choice> {
    vec![
        Choice::new("auto", "Auto"),
        Choice::new("true", "Always observe"),
        Choice::new("false", "Never observe"),
    ]
}

fn attachment_value(key: &str) -> Option<Value> {
    match key {
        "auto" => Some(Value::String("auto".to_owned())),
        "true" => Some(Value::Bool(true)),
        "false" => Some(Value::Bool(false)),
        _ => None,
    }
}

fn attachment_key(value: &Value) -> String {
    match value {
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) if text == "auto" => "auto".to_owned(),
        _ => "custom".to_owned(),
    }
}

fn model_choices(current: &str, models: &[CatalogModel], scope: Scope) -> Vec<Choice> {
    let auto_label = match scope {
        Scope::Personal => "Auto (personal default)",
        Scope::Factory => "Auto (factory default)",
    };
    let mut choices = vec![Choice::new("auto", auto_label)];
    choices.extend(models.iter().map(|model| {
        Choice::new(
            &model.id,
            model.model_name.as_deref().unwrap_or(&model.id),
        )
    }));
    if current != "auto" && !models.iter().any(|model| model.id == current) {
        choices.push(Choice::new(current, current));
    }
    choices
}

async fn load_config(url: &str) -> Result<OmConfig, ApiError> {
    Ok(api::get::<ConfigResponse>(url).await?.config)
}

async fn load_models(url: &str) -> Result<Vec<CatalogModel>, ApiError> {
    Ok(api::get::<CatalogResponse>(url).await?.models)
}

async fn put_config(path: &str, body: &impl Serialize) -> Result<OmConfig, String> {
    let saved: SaveResponse = api::put(path, body)
        .await
        .map_err(|error| error.to_string())?;
    if saved.ok {
        Ok(saved.config)
    } else {
        Err("The server did not confirm the memory setting.".to_owned())
    }
}

#[component]
pub(super) fn MemorySettings(project_id: String) -> Element {
    let mut scope = use_signal(|| Scope::Factory);
    let pending = use_signal(|| false);
    let reload_epoch = use_signal(|| 0_u32);
    let scope_key = scope().key(&project_id);
    let editor_key = format!("{scope_key}:{}", reload_epoch());
    rsx! {
        section { class: "settings-group memory", "aria-labelledby": "settings-memory",
            h1 { id: "settings-memory", "Memory" }
            p { class: "muted", "Observational memory settings for your account and this factory." }
            div { role: "group", "aria-label": "Memory settings scope",
                button {
                    r#type: "button",
                    "aria-pressed": scope() == Scope::Personal,
                    disabled: pending(),
                    onclick: move |_| scope.set(Scope::Personal),
                    "Personal"
                }
                button {
                    r#type: "button",
                    "aria-pressed": scope() == Scope::Factory,
                    disabled: pending(),
                    onclick: move |_| scope.set(Scope::Factory),
                    "This factory"
                }
            }
            for editor_key in [editor_key] {
                MemoryScopeEditor {
                    key: "{editor_key}",
                    project_id: project_id.clone(),
                    scope: scope(),
                    pending,
                    reload_epoch,
                }
            }
        }
    }
}

#[component]
fn MemoryScopeEditor(
    project_id: String,
    scope: Scope,
    pending: Signal<bool>,
    mut reload_epoch: Signal<u32>,
) -> Element {
    let config_url = scope.config_url(&project_id);
    let catalog_url = scope.catalog_url(&project_id);
    let settings = use_resource(use_reactive!(|config_url| async move {
        load_config(&config_url).await
    }));
    let models = use_resource(use_reactive!(|catalog_url| async move {
        load_models(&catalog_url).await
    }));
    let fetched = match &*settings.read() {
        Some(Ok(loaded)) => Some(loaded.clone()),
        _ => None,
    };
    let current = fetched.clone();
    let settings_error = match &*settings.read() {
        Some(Err(error)) => Some(error.to_string()),
        _ => None,
    };
    let models_error = match &*models.read() {
        Some(Err(error)) => Some(error.to_string()),
        _ => None,
    };
    let catalog = match &*models.read() {
        Some(Ok(loaded)) => loaded.clone(),
        _ => Vec::new(),
    };
    let form = match current {
        Some(initial) => rsx! {
            MemoryForm {
                project_id: project_id.clone(),
                scope,
                initial,
                models: catalog,
                pending,
            }
        },
        None => match settings_error.as_deref() {
            Some(_) => rsx! {
                p { role: "status", "Memory settings could not be loaded." }
                button {
                    r#type: "button",
                    disabled: pending(),
                    onclick: move |_| reload_epoch += 1,
                    "Retry"
                }
            },
            None => rsx! { p { role: "status", "Loading memory settings…" } },
        },
    };
    rsx! {
        div { class: "memory-card",
            div { class: "memory-card-heading",
                h2 { "{scope.label()}" }
                button {
                    r#type: "button",
                    disabled: pending(),
                    onclick: move |_| reload_epoch += 1,
                    "Reload settings"
                }
                if pending() {
                    p { role: "status", "Saving memory settings…" }
                }
            }
            if let Some(message) = settings_error {
                p { class: "error", role: "alert", "Memory settings reload failed: {message}" }
            }
            if let Some(message) = models_error {
                p { class: "error", role: "alert", "Model list unavailable: {message}" }
            }
            {form}
        }
    }
}

#[component]
fn MemoryForm(
    project_id: String,
    scope: Scope,
    initial: OmConfig,
    models: Vec<CatalogModel>,
    pending: Signal<bool>,
) -> Element {
    let mut config = use_signal(|| initial.clone());
    use_effect(use_reactive!(|(initial)| config.set(initial)));
    rsx! {
        RoleModelForm {
            project_id: project_id.clone(),
            scope,
            role: Role::Observer,
            config,
            models: models.clone(),
            pending,
        }
        RoleModelForm {
            project_id: project_id.clone(),
            scope,
            role: Role::Reflector,
            config,
            models,
            pending,
        }
        ThresholdForm { project_id: project_id.clone(), scope, config, pending }
        AttachmentsForm { project_id, scope, config, pending }
    }
}

#[component]
fn RoleModelForm(
    project_id: String,
    scope: Scope,
    role: Role,
    config: Signal<OmConfig>,
    models: Vec<CatalogModel>,
    mut pending: Signal<bool>,
) -> Element {
    let loaded = config.read().clone();
    let saved = role.saved(&loaded).clone();
    let mut selected = use_signal(|| saved.model.clone());
    let mut last_saved = use_signal(|| saved.model.clone());
    let mut failure = use_signal(|| None::<String>);
    let latest_model = role.saved(&config.read()).model.clone();
    use_effect(use_reactive!(|(latest_model)| {
        if *last_saved.peek() != latest_model {
            selected.set(latest_model.clone());
            last_saved.set(latest_model);
        }
    }));
    let choices = model_choices(&saved.model, &models, scope);
    let id = format!("memory-{}-model", role.key());
    let dirty = selected() != saved.model;
    rsx! {
        h3 { "{role.label()}" }
        dl {
            dt { "Configured" }
            dd { "{saved.model}" }
            dt { "Effective model" }
            dd { "{saved.effective_model_id}" }
            dt { "Model source" }
            dd { "{saved.effective_model_source}" }
            dt { "Provider status" }
            dd { "{saved.provider_status}" }
        }
        label { r#for: "{id}", "{role.label()}" }
        select {
            id: "{id}",
            disabled: pending(),
            value: "{selected}",
            onchange: move |event| {
                selected.set(event.value());
                failure.set(None);
            },
            for choice in choices {
                option {
                    key: "{choice.value}",
                    value: "{choice.value}",
                    selected: selected() == choice.value,
                    "{choice.label}"
                }
            }
        }
        button {
            r#type: "button",
            disabled: pending() || !dirty,
            onclick: move |_| {
                if *pending.peek() {
                    return;
                }
                let patch = ModelPatch {
                    factory_id: scope.factory_id(&project_id),
                    model_id: selected.peek().clone(),
                };
                let path = role.model_path();
                pending.set(true);
                spawn(async move {
                    failure.set(None);
                    match put_config(&path, &patch).await {
                        Ok(updated) => {
                            let saved_model = role.saved(&updated).model.clone();
                            selected.set(saved_model.clone());
                            last_saved.set(saved_model);
                            config.set(updated);
                        }
                        Err(message) => failure.set(Some(message)),
                    }
                    pending.set(false);
                });
            },
            "Save model"
        }
        if let Some(message) = failure() {
            p { class: "error", role: "alert", "{message}" }
        }
    }
}

#[component]
fn ThresholdForm(
    project_id: String,
    scope: Scope,
    config: Signal<OmConfig>,
    mut pending: Signal<bool>,
) -> Element {
    let saved = config.read().clone();
    let saved_observation = saved.observation_threshold;
    let saved_reflection = saved.reflection_threshold;
    let mut observation = use_signal(|| threshold_input(saved_observation));
    let mut reflection = use_signal(|| threshold_input(saved_reflection));
    let mut last_observation = use_signal(|| saved_observation);
    let mut last_reflection = use_signal(|| saved_reflection);
    let mut failure = use_signal(|| None::<String>);
    let latest = Some((
        config.read().observation_threshold,
        config.read().reflection_threshold,
    ));
    use_effect(use_reactive!(|(latest)| {
        if let Some((latest_observation, latest_reflection)) = latest {
            if *last_observation.peek() != latest_observation {
                observation.set(threshold_input(latest_observation));
                last_observation.set(latest_observation);
            }
            if *last_reflection.peek() != latest_reflection {
                reflection.set(threshold_input(latest_reflection));
                last_reflection.set(latest_reflection);
            }
        }
    }));
    let observation_check = observation_threshold(&observation.read());
    let reflection_check = reflection_threshold(&reflection.read());
    let observation_changed =
        matches!(observation_check, Ok(tokens) if threshold_changed(tokens, saved_observation));
    let reflection_changed =
        matches!(reflection_check, Ok(tokens) if threshold_changed(tokens, saved_reflection));
    let can_save = observation_check.is_ok()
        && reflection_check.is_ok()
        && (observation_changed || reflection_changed);
    rsx! {
        h3 { "Thresholds" }
        p { class: "muted", "Token counts that trigger observation and reflection." }
        label { r#for: "memory-observation-threshold", "Observation threshold" }
        input {
            id: "memory-observation-threshold",
            r#type: "number",
            min: "2000.5",
            step: "any",
            value: "{observation}",
            disabled: pending(),
            "aria-invalid": if observation_check.is_err() { "true" } else { "false" },
            oninput: move |event| {
                observation.set(event.value());
                failure.set(None);
            },
        }
        if let Err(message) = observation_check {
            p { class: "error", role: "alert", "{message}" }
        }
        label { r#for: "memory-reflection-threshold", "Reflection threshold" }
        input {
            id: "memory-reflection-threshold",
            r#type: "number",
            min: "0.5",
            step: "any",
            value: "{reflection}",
            disabled: pending(),
            "aria-invalid": if reflection_check.is_err() { "true" } else { "false" },
            oninput: move |event| {
                reflection.set(event.value());
                failure.set(None);
            },
        }
        if let Err(message) = reflection_check {
            p { class: "error", role: "alert", "{message}" }
        }
        button {
            r#type: "button",
            disabled: pending() || !can_save,
            onclick: move |_| {
                if *pending.peek() {
                    return;
                }
                let observation_value = observation_threshold(&observation.peek()).ok();
                let reflection_value = reflection_threshold(&reflection.peek()).ok();
                let patch = ThresholdPatch {
                    factory_id: scope.factory_id(&project_id),
                    observation_threshold: observation_value
                        .filter(|tokens| threshold_changed(*tokens, saved_observation)),
                    reflection_threshold: reflection_value
                        .filter(|tokens| threshold_changed(*tokens, saved_reflection)),
                };
                pending.set(true);
                spawn(async move {
                    failure.set(None);
                    match put_config(&format!("{OM_CONFIG}/thresholds"), &patch).await {
                        Ok(updated) => {
                            observation.set(threshold_input(updated.observation_threshold));
                            reflection.set(threshold_input(updated.reflection_threshold));
                            last_observation.set(updated.observation_threshold);
                            last_reflection.set(updated.reflection_threshold);
                            config.set(updated);
                        }
                        Err(message) => failure.set(Some(message)),
                    }
                    pending.set(false);
                });
            },
            "Save thresholds"
        }
        if let Some(message) = failure() {
            p { class: "error", role: "alert", "{message}" }
        }
    }
}

#[component]
fn AttachmentsForm(
    project_id: String,
    scope: Scope,
    config: Signal<OmConfig>,
    mut pending: Signal<bool>,
) -> Element {
    let saved = config.read().clone();
    let saved_value = saved.observe_attachments.clone();
    let saved_key = attachment_key(&saved_value);
    let mut selected = use_signal(|| saved_key.clone());
    let mut last_saved = use_signal(|| saved_value.clone());
    let mut failure = use_signal(|| None::<String>);
    let latest_value = Some(config.read().observe_attachments.clone());
    use_effect(use_reactive!(|(latest_value)| {
        if let Some(latest_value) = latest_value {
            if *last_saved.peek() != latest_value {
                selected.set(attachment_key(&latest_value));
                last_saved.set(latest_value);
            }
        }
    }));
    let mut choices = attachment_choices();
    if saved_key == "custom" {
        choices.push(Choice::new("custom", "Custom value (saved)"));
    }
    let dirty = selected() != saved_key;
    rsx! {
        h3 { "Attachments" }
        p { class: "muted", "Whether observational memory reads files attached to messages." }
        if saved_key == "custom" {
            p { class: "muted", "Saved value: {saved_value}" }
        }
        label { r#for: "memory-observe-attachments", "Observe attachments" }
        select {
            id: "memory-observe-attachments",
            disabled: pending(),
            value: "{selected}",
            onchange: move |event| {
                selected.set(event.value());
                failure.set(None);
            },
            for choice in choices {
                option {
                    key: "{choice.value}",
                    value: "{choice.value}",
                    disabled: choice.value == "custom",
                    selected: selected() == choice.value,
                    "{choice.label}"
                }
            }
        }
        button {
            r#type: "button",
            disabled: pending() || !dirty,
            onclick: move |_| {
                if *pending.peek() {
                    return;
                }
                let Some(value) = attachment_value(&selected.peek()) else {
                    return;
                };
                let patch = AttachmentsPatch {
                    factory_id: scope.factory_id(&project_id),
                    value,
                };
                pending.set(true);
                spawn(async move {
                    failure.set(None);
                    match put_config(&format!("{OM_CONFIG}/observe-attachments"), &patch).await {
                        Ok(updated) => {
                            let saved_value = updated.observe_attachments.clone();
                            selected.set(attachment_key(&saved_value));
                            last_saved.set(saved_value);
                            config.set(updated);
                        }
                        Err(message) => failure.set(Some(message)),
                    }
                    pending.set(false);
                });
            },
            "Save attachments setting"
        }
        if let Some(message) = failure() {
            p { class: "error", role: "alert", "{message}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        AttachmentsPatch, MODEL_CATALOG, ModelPatch, OM_CONFIG, Role, Scope, ThresholdPatch,
        attachment_key, attachment_value, observation_threshold, reflection_threshold,
        threshold_changed,
    };

    #[test]
    fn observation_threshold_requires_a_positive_value_above_the_server_floor() {
        assert!(observation_threshold("2000").is_err());
        assert_eq!(observation_threshold(" 2001 "), Ok(2001.0));
        assert_eq!(observation_threshold("2000.5"), Ok(2000.5));
        assert!(observation_threshold("2000.4").is_err());
        assert!(observation_threshold("NaN").is_err());
        assert!(observation_threshold("").is_err());
    }

    #[test]
    fn accepted_threshold_inputs_round_to_server_persisted_values() {
        assert_eq!(
            (observation_threshold("2000.5").unwrap() + 0.5).floor(),
            2001.0
        );
        assert_eq!((reflection_threshold("0.5").unwrap() + 0.5).floor(), 1.0);
    }

    #[test]
    fn untouched_fractional_thresholds_are_not_included_in_patches() {
        assert!(!threshold_changed(30_000.5, 30_000.5));
        assert!(!threshold_changed(1_500.4, 1_500.4));
        assert!(!threshold_changed(30_001.0, 30_000.5));
        assert!(threshold_changed(30_000.4, 30_000.5));
    }

    #[test]
    fn reflection_threshold_requires_a_positive_finite_value() {
        assert!(reflection_threshold("0").is_err());
        assert_eq!(reflection_threshold("1.5"), Ok(1.5));
        assert_eq!(reflection_threshold("0.5"), Ok(0.5));
        assert!(reflection_threshold("0.49").is_err());
        assert!(reflection_threshold("-5").is_err());
        assert!(reflection_threshold("inf").is_err());
    }

    #[test]
    fn attachment_keys_round_trip_through_the_patch_value() {
        for key in ["auto", "true", "false"] {
            let value = attachment_value(key).expect("known choice");
            assert_eq!(attachment_key(&value), key);
        }
        assert_eq!(attachment_value("custom"), None);
        assert_eq!(attachment_key(&json!(["image/*"])), "custom");
        assert_eq!(attachment_key(&Value::Null), "custom");
    }

    #[test]
    fn personal_and_factory_scopes_address_their_own_config_and_catalog() {
        assert_eq!(Scope::Personal.config_url("factory/one"), OM_CONFIG);
        assert_eq!(
            Scope::Personal.catalog_url("factory/one"),
            format!("{MODEL_CATALOG}?scope=user")
        );
        assert_eq!(
            Scope::Factory.config_url("factory/one"),
            format!("{OM_CONFIG}?factoryId=factory%2Fone")
        );
        assert_eq!(
            Scope::Factory.catalog_url("factory/one"),
            format!("{MODEL_CATALOG}?factoryId=factory%2Fone")
        );
    }

    #[test]
    fn write_payloads_omit_factory_id_only_for_personal_settings() {
        assert_eq!(Role::Observer.model_path(), "/web/config/om/observer/model");
        assert_eq!(
            Role::Reflector.model_path(),
            "/web/config/om/reflector/model"
        );
        let model = ModelPatch {
            factory_id: None,
            model_id: "auto".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(model).unwrap(),
            json!({"modelId":"auto"})
        );
        let factory_model = ModelPatch {
            factory_id: Some("factory-1".to_owned()),
            model_id: "anthropic/claude-x".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(factory_model).unwrap(),
            json!({"factoryId":"factory-1","modelId":"anthropic/claude-x"})
        );
        let thresholds = ThresholdPatch {
            factory_id: Some("factory-1".to_owned()),
            observation_threshold: Some(20_001.0),
            reflection_threshold: None,
        };
        assert_eq!(
            serde_json::to_value(thresholds).unwrap(),
            json!({"factoryId":"factory-1","observationThreshold":20001.0})
        );
        let attachments = AttachmentsPatch {
            factory_id: None,
            value: json!(false),
        };
        assert_eq!(
            serde_json::to_value(attachments).unwrap(),
            json!({"value":false})
        );
        let factory_attachments = AttachmentsPatch {
            factory_id: Some("factory-1".to_owned()),
            value: json!(true),
        };
        assert_eq!(
            serde_json::to_value(factory_attachments).unwrap(),
            json!({"factoryId":"factory-1","value":true})
        );
    }
}
