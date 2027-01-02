use std::collections::HashSet;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api;

const THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];
const DEFAULT_THINKING_LEVEL: &str = "medium";
const MAX_MODEL_ID_CHARS: usize = 256;
const UNAVAILABLE_SUFFIX: &str = " (unavailable)";
const UNSUPPORTED_CHAT_REASON: &str =
    "This model does not have a verified controller chat route yet.";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionAddress {
    session_id: String,
    resource_id: String,
    thread_id: String,
    model_id: String,
    #[serde(default)]
    settings: SessionSettings,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionSettings {
    thinking_level: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelCatalog {
    #[serde(default)]
    model_packs: Vec<ModelPack>,
    #[serde(default)]
    default_model_pack_id: Option<String>,
    #[serde(default)]
    model_selection: Value,
    #[serde(default)]
    models: Vec<CatalogModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPack {
    id: String,
    name: String,
    #[serde(default)]
    models: Vec<PackModel>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackModel {
    model_id: String,
    thinking_level: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    model_name: String,
    provider: String,
    #[serde(default)]
    chat_supported: Option<bool>,
    #[serde(default)]
    chat_support_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedSelection {
    #[serde(default)]
    model_selection: Value,
}

#[derive(Clone)]
struct Choice {
    key: String,
    label: String,
    selection: Value,
    disabled: bool,
    reason: Option<String>,
}

pub(super) struct SessionModels {
    address: SessionAddress,
    catalog: ModelCatalog,
}

/// Mirrors the server's `factory_js_text::is_whitespace` set used by `parse_model_id`.
const fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Mirrors the server `parse_model_id` syntax gate that the turn consumer applies to a
/// pack head before saving and routing it.
fn model_id_is_usable(raw: &str) -> bool {
    let trimmed = raw.trim_matches(js_whitespace);
    let Some((provider, model)) = trimmed.split_once('/') else {
        return false;
    };
    trimmed.chars().count() <= MAX_MODEL_ID_CHARS
        && !provider.is_empty()
        && !provider.chars().any(js_whitespace)
        && model.chars().next().is_some_and(|c| !js_whitespace(c))
        && model.chars().last().is_some_and(|c| !js_whitespace(c))
        && !model.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// Mirrors the server thinking-level whitelist, preferring the first valid candidate
/// (pack entry, then session settings); malformed optional config falls back to medium.
fn usable_thinking<'a>(pack_level: Option<&'a str>, settings_level: Option<&'a str>) -> &'a str {
    for candidate in [pack_level, settings_level] {
        if let Some(level) = candidate
            && THINKING_LEVELS.contains(&level)
        {
            return level;
        }
    }
    DEFAULT_THINKING_LEVEL
}

/// The server requires the pack's first entry to exist and parse before it saves and
/// routes a pack selection; the catalog projection lists server models, not scoped
/// direct-provider keys, so membership must not gate availability.
fn model_id_is_supported(catalog: &ModelCatalog, model_id: &str) -> bool {
    catalog
        .models
        .iter()
        .find(|model| model.id == model_id)
        .is_none_or(|model| model.chat_supported != Some(false))
}

fn pack_head_usable(catalog: &ModelCatalog, pack: &ModelPack) -> bool {
    pack.models.first().is_some_and(|entry| {
        model_id_is_usable(&entry.model_id) && model_id_is_supported(catalog, &entry.model_id)
    })
}

fn default_choice(catalog: &ModelCatalog) -> Choice {
    let default_pack = catalog
        .default_model_pack_id
        .as_deref()
        .and_then(|id| catalog.model_packs.iter().find(|pack| pack.id == id));
    let usable = default_pack.is_some_and(|pack| pack_head_usable(catalog, pack));
    let reason = default_pack
        .and_then(|pack| pack.models.first())
        .and_then(|entry| {
            catalog
                .models
                .iter()
                .find(|model| model.id == entry.model_id)
        })
        .filter(|model| model.chat_supported == Some(false))
        .map(|model| {
            model
                .chat_support_reason
                .clone()
                .unwrap_or_else(|| UNSUPPORTED_CHAT_REASON.to_owned())
        })
        .or_else(|| {
            default_pack
                .and_then(|pack| pack.models.first())
                .and_then(|entry| {
                    catalog
                        .models
                        .iter()
                        .find(|model| model.id == entry.model_id)
                })
                .filter(|model| model.chat_supported == Some(false))
                .map(|_| UNSUPPORTED_CHAT_REASON.to_owned())
        });
    let label = match default_pack {
        Some(_) if usable => "Factory default".to_owned(),
        Some(_) => format!(
            "Factory default{UNAVAILABLE_SUFFIX}{}",
            reason
                .as_deref()
                .map_or_else(String::new, |reason| format!(": {reason}"))
        ),
        None => "Factory default (no default pack set)".to_owned(),
    };
    Choice {
        key: "default".to_owned(),
        label,
        selection: json!({"kind":"default"}),
        disabled: !usable,
        reason,
    }
}

fn choices(data: &SessionModels) -> Vec<Choice> {
    let mut options = vec![default_choice(&data.catalog)];
    options.extend(data.catalog.model_packs.iter().map(|pack| {
        let usable = pack_head_usable(&data.catalog, pack);
        Choice {
            key: format!("pack:{}", pack.id),
            label: match usable {
                true => format!("Pack: {}", pack.name),
                false => format!(
                    "Pack: {}{UNAVAILABLE_SUFFIX}{}",
                    pack.name,
                    pack.models
                        .first()
                        .and_then(|entry| data
                            .catalog
                            .models
                            .iter()
                            .find(|model| model.id == entry.model_id))
                        .filter(|model| model.chat_supported == Some(false))
                        .map(|model| {
                            format!(
                                ": {}",
                                model
                                    .chat_support_reason
                                    .as_deref()
                                    .unwrap_or(UNSUPPORTED_CHAT_REASON)
                            )
                        })
                        .unwrap_or_default()
                ),
            },
            selection: json!({"kind":"pack","packId":pack.id}),
            disabled: !usable,
            reason: pack
                .models
                .first()
                .and_then(|entry| {
                    data.catalog
                        .models
                        .iter()
                        .find(|model| model.id == entry.model_id)
                })
                .filter(|model| model.chat_supported == Some(false))
                .and_then(|model| model.chat_support_reason.clone()),
        }
    }));
    let mut seen = HashSet::new();
    for model in &data.catalog.models {
        if !seen.insert(model.id.as_str()) {
            continue;
        }
        let thinking = usable_thinking(
            data.catalog
                .model_packs
                .iter()
                .flat_map(|pack| &pack.models)
                .find(|entry| entry.model_id == model.id)
                .and_then(|entry| entry.thinking_level.as_deref()),
            data.address.settings.thinking_level.as_deref(),
        );
        let usable = model_id_is_usable(&model.id) && model.chat_supported != Some(false);
        options.push(Choice {
            key: format!("model:{}", model.id),
            label: match usable {
                true => format!("Model: {} · {}", model.model_name, model.provider),
                false => format!(
                    "Model: {} · {}{UNAVAILABLE_SUFFIX}{}",
                    model.model_name,
                    model.provider,
                    model
                        .chat_support_reason
                        .as_deref()
                        .filter(|_| model.chat_supported == Some(false))
                        .map_or_else(
                            || {
                                if model.chat_supported == Some(false) {
                                    format!(": {UNSUPPORTED_CHAT_REASON}")
                                } else {
                                    String::new()
                                }
                            },
                            |reason| format!(": {reason}"),
                        )
                ),
            },
            selection: json!({
                "kind":"model",
                "modelId":model.id,
                "thinkingLevel":thinking
            }),
            disabled: !usable,
            reason: (model.chat_supported == Some(false))
                .then(|| model.chat_support_reason.clone())
                .flatten(),
        });
    }
    let selection = &data.catalog.model_selection;
    if selection["kind"] == "pack"
        && let Some(id) = selection["packId"].as_str()
        && !options
            .iter()
            .any(|choice| choice.key == format!("pack:{id}"))
    {
        options.push(Choice {
            key: format!("pack:{id}"),
            label: format!("Unavailable pack: {id}"),
            selection: json!({"kind":"pack","packId":id}),
            disabled: true,
            reason: None,
        });
    }
    if selection["kind"] == "model"
        && !options
            .iter()
            .any(|choice| choice.key == format!("model:{}", data.address.model_id))
    {
        options.push(Choice {
            key: format!("model:{}", data.address.model_id),
            label: format!("Unavailable model: {}", data.address.model_id),
            selection: Value::Null,
            disabled: true,
            reason: None,
        });
    }
    options
}

fn selected_key(data: &SessionModels) -> String {
    match data.catalog.model_selection["kind"].as_str() {
        Some("default") => "default".to_owned(),
        Some("pack") => data.catalog.model_selection["packId"]
            .as_str()
            .map(|id| format!("pack:{id}"))
            .unwrap_or_else(|| "default".to_owned()),
        _ => format!("model:{}", data.address.model_id),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Submitted {
    Default,
    Pack(String),
    Model,
    Unknown,
}

/// Types the submitted selection so acknowledgement matching cannot confuse kinds:
/// a pack choice needs a non-blank pack id, a model choice needs kind "model".
fn submitted_choice(selection: &Value) -> Submitted {
    match selection["kind"].as_str() {
        Some("default") => Submitted::Default,
        Some("pack") => match selection["packId"].as_str().map(str::trim) {
            Some(id) if !id.is_empty() => Submitted::Pack(id.to_owned()),
            _ => Submitted::Unknown,
        },
        Some("model") => Submitted::Model,
        _ => Submitted::Unknown,
    }
}

/// Matches the server acknowledgement against the typed submitted choice. A pack
/// acknowledgement confirms only with the exact non-blank submitted pack id; the
/// default intent confirms with ANY non-blank pack id because the server may resolve
/// the factory default to a different pack during the PUT. A model acknowledgement
/// confirms a submitted model choice. Missing or unknown selections stay unconfirmed.
fn ack_confirmed(response: &SavedSelection, submitted: Submitted) -> bool {
    let kind = response.model_selection["kind"].as_str();
    let pack_id = response.model_selection["packId"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    match submitted {
        Submitted::Default => kind == Some("pack") && pack_id.is_some(),
        Submitted::Pack(id) => kind == Some("pack") && pack_id == Some(id.as_str()),
        Submitted::Model => kind == Some("model"),
        Submitted::Unknown => false,
    }
}

pub(super) enum LoadError {
    Address(String),
    Catalog(String),
}

pub(super) type SessionData = Resource<Result<SessionModels, LoadError>>;

pub(super) fn can_send(data: SessionData) -> bool {
    data.state()() == UseResourceState::Ready
        && matches!(&*data.read(), Some(Ok(_) | Err(LoadError::Catalog(_))))
}

async fn load(project: &str, controller_id: &str, thread_id: &str) -> Result<SessionModels, LoadError> {
    // Unqualified overview returns the live binding; the threadId-qualified variant
    // echoes the requested thread while serving the active thread's model/settings.
    let overview_path = format!(
        "/api/agent-controller/code/sessions/{}",
        api::encode(controller_id),
    );
    let address = api::get_project::<SessionAddress>(&overview_path, project)
        .await
        .map_err(|error| LoadError::Address(error.to_string()))?;
    if address.session_id != controller_id || address.resource_id.is_empty() {
        return Err(LoadError::Address(
            "The current session address could not be verified.".to_owned(),
        ));
    }
    if address.thread_id != thread_id {
        return Err(LoadError::Address(format!(
            "This historical view ({thread_id}) is not the live thread ({}); sending messages and editing the model are unavailable here.",
            address.thread_id
        )));
    }
    let catalog_path = format!(
        "/web/config/models?resourceId={}&threadId={}&sessionId={}",
        api::encode(&address.resource_id),
        api::encode(&address.thread_id),
        api::encode(&address.session_id),
    );
    let catalog = api::get_project::<ModelCatalog>(&catalog_path, project)
        .await
        .map_err(|error| LoadError::Catalog(error.to_string()))?;
    Ok(SessionModels { address, catalog })
}

pub(super) fn use_session_models(project: &str, controller_id: &str, thread_id: &str) -> SessionData {
    let project = project.to_owned();
    let controller_id = controller_id.to_owned();
    let thread_id = thread_id.to_owned();
    use_resource(use_reactive!(|(project, controller_id, thread_id)| async move {
        load(&project, &controller_id, &thread_id).await
    }))
}

#[component]
pub(super) fn SessionModelPicker(project_id: String, mut data: SessionData) -> Element {
    let mut draft = use_signal(|| None::<String>);
    let mut saving = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut success = use_signal(|| None::<String>);
    match &*data.read() {
        None => rsx! {
            section { class: "session-model-picker", "data-testid": "session-model-picker",
                p { role: "status", "Loading session models…" }
            }
        },
        Some(Err(LoadError::Address(error) | LoadError::Catalog(error))) => rsx! {
            section { class: "session-model-picker", "data-testid": "session-model-picker",
                p { role: "alert", "data-testid": "session-model-unavailable", "Session model selection is unavailable. {error}" }
                button {
                    r#type: "button",
                    "data-testid": "session-model-retry",
                    onclick: move |_| data.restart(),
                    "Retry model loading"
                }
            }
        },
        Some(Ok(session)) => {
            let refreshing = data.state()() == UseResourceState::Pending;
            let choices = choices(session);
            let saved_key = selected_key(session);
            // A draft key that no longer exists in the fresh catalog is stale; fall
            // back to the authoritative GET-derived choice.
            let choice = match draft() {
                Some(key) if choices.iter().any(|item| item.key == key) => key,
                _ => saved_key.clone(),
            };
            let changed = choice != saved_key;
            let resource_id = session.address.resource_id.clone();
            let session_id = session.address.session_id.clone();
            let thread_id = session.address.thread_id.clone();
            let selected_choice = choices.iter().find(|item| item.key == choice).cloned();
            rsx! {
                section { class: "session-model-picker", "data-testid": "session-model-picker", aria_busy: saving(),
                    label { r#for: "session-model-choice", "Session model" }
                    if let Some(reason) = selected_choice.as_ref().and_then(|item| item.reason.as_deref()) {
                        p { class: "error", role: "status", "data-testid": "session-model-support-reason", "{reason}" }
                    }
                    select {
                        id: "session-model-choice",
                        "data-testid": "session-model-choice",
                        value: "{choice}",
                        disabled: saving() || refreshing,
                        onchange: move |event| {
                            draft.set(Some(event.value()));
                            failure.set(None);
                            success.set(None);
                        },
                        for option in &choices {
                            option { key: "{option.key}", value: "{option.key}", selected: option.key == choice, disabled: option.disabled, "{option.label}" }
                        }
                    }
                    button {
                        r#type: "button",
                        "data-testid": "session-model-save",
                        disabled: saving() || refreshing || !changed || selected_choice.as_ref().is_none_or(|item| item.disabled),
                        onclick: move |_| {
                            let Some(selected) = selected_choice.clone() else { return };
                            if *saving.peek() || data.pending() || selected.disabled || selected.selection.is_null() {
                                return;
                            }
                            saving.set(true);
                            failure.set(None);
                            success.set(None);
                            let body = json!({
                                "resourceId":resource_id,
                                "sessionId":session_id,
                                "threadId":thread_id,
                                "selection":selected.selection.clone(),
                            });
                            let submitted = submitted_choice(&selected.selection);
                            let project_id = project_id.clone();
                            spawn(async move {
                                match api::put_for_project::<SavedSelection>("/web/config/session-model", &body, Some(&project_id)).await {
                                    Ok(response) => {
                                        if ack_confirmed(&response, submitted) {
                                            draft.set(None);
                                            success.set(Some("Session model saved.".to_owned()));
                                        } else {
                                            failure.set(Some("The session model was not confirmed by the server.".to_owned()));
                                        }
                                        data.restart();
                                    }
                                    Err(error) => {
                                        failure.set(Some(error.to_string()));
                                        data.restart();
                                    }
                                }
                                saving.set(false);
                            });
                        },
                        if saving() { "Saving…" } else { "Save session model" }
                    }
                    if let Some(message) = failure() {
                        p { role: "alert", "data-testid": "session-model-error", "{message}" }
                    }
                    if let Some(message) = success() {
                        p { role: "status", "data-testid": "session-model-saved", "{message}" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPUS: &str = "anthropic/claude-opus-4-6";
    const OPUS_KEY: &str = "model:anthropic/claude-opus-4-6";
    const FAST: &str = "anthropic/claude-haiku-4-5";

    fn catalog(value: Value) -> ModelCatalog {
        serde_json::from_value(value).unwrap_or_else(|error| panic!("catalog: {error}"))
    }

    fn session_json(catalog: Value) -> Value {
        json!({
            "sessionId": "session-1",
            "resourceId": "resource-1",
            "threadId": "thread-1",
            "modelId": OPUS,
            "settings": {"thinkingLevel": "high"},
            "modelCatalog": catalog,
        })
    }

    fn catalog_json(models: Value) -> Value {
        json!({
            "modelPacks": models,
            "defaultModelPackId": "fast",
            "modelSelection": {"kind": "pack", "packId": "fast"},
            "models": [],
        })
    }

    fn parse(payload: Value) -> SessionModels {
        let address: SessionAddress =
            serde_json::from_value(payload.clone()).expect("session address parses");
        let catalog: ModelCatalog =
            serde_json::from_value(payload["modelCatalog"].clone()).expect("model catalog parses");
        SessionModels { address, catalog }
    }

    fn choice(data: &SessionModels, key: &str) -> Choice {
        choices(data)
            .into_iter()
            .find(|choice| choice.key == key)
            .expect("choice exists")
    }

    fn saved_response(kind: &str, pack_id: Option<&str>) -> SavedSelection {
        SavedSelection {
            model_selection: json!({"kind": kind, "packId": pack_id}),
        }
    }

    #[test]
    fn factory_default_needs_a_default_pack() {
        let without = default_choice(&catalog(json!({
            "modelPacks": [], "defaultModelPackId": null, "modelSelection": {"kind":"model"}, "models": []
        })));
        assert!(without.disabled);
        assert_eq!(without.label, "Factory default (no default pack set)");

        let missing = default_choice(&catalog(json!({
            "modelPacks": [{"id":"fast","name":"Fast","models":[]}],
            "defaultModelPackId": "gone",
            "models": []
        })));
        assert!(missing.disabled);

        let set = default_choice(&catalog(json!({
            "modelPacks": [{"id":"fast","name":"Fast","models":[{"modelId": FAST}]}],
            "defaultModelPackId": "fast",
            "models": []
        })));
        assert!(!set.disabled);
        assert_eq!(set.key, "default");
        assert_eq!(set.label, "Factory default");
        assert_eq!(set.selection, json!({"kind":"default"}));
    }

    #[test]
    fn default_head_invalid_disables_default_choice() {
        let data = parse(session_json(catalog_json(json!([
            {"id": "fast", "name": "Fast", "models": [{"modelId": "no-slash"}]},
        ]))));
        let default = choice(&data, "default");
        assert!(default.disabled);
        assert_eq!(
            default.label,
            format!("Factory default{UNAVAILABLE_SUFFIX}")
        );
    }

    #[test]
    fn packs_are_disabled_only_for_missing_or_invalid_heads() {
        let data = parse(session_json(catalog_json(json!([
            {"id": "no-head", "name": "No head", "models": []},
            {"id": "bad-syntax", "name": "Bad syntax", "models": [{"modelId": "claude-opus-4-6"}]},
            {"id": "empty-provider", "name": "Empty provider", "models": [{"modelId": "/claude-opus-4-6"}]},
            {"id": "padded-provider", "name": "Padded provider", "models": [{"modelId": "anth ropac/claude-opus-4-6"}]},
            {"id": "padded-model", "name": "Padded model", "models": [{"modelId": "anthropic/\tclaude-opus-4-6"}]},
            {"id": "line-break-model", "name": "Line break model", "models": [{"modelId": "anthropic/claude-opus-4-6\nopus"}]},
            {"id": "fast", "name": "Fast", "models": [{"modelId": FAST}]},
        ]))));
        let expected = [
            ("pack:no-head", true),
            ("pack:bad-syntax", true),
            ("pack:empty-provider", true),
            ("pack:padded-provider", true),
            ("pack:padded-model", true),
            ("pack:line-break-model", true),
            ("pack:fast", false),
        ];
        for (key, disabled) in expected {
            assert_eq!(choice(&data, key).disabled, disabled, "{key}");
        }
    }

    #[test]
    fn scoped_direct_head_absent_from_catalog_models_stays_selectable() {
        let data = parse(session_json(catalog_json(json!([
            {"id": "opus-direct", "name": "Opus direct", "models": [{"modelId": OPUS}]},
            {"id": "fast", "name": "Fast", "models": [{"modelId": FAST}]},
        ]))));
        let opus = choice(&data, "pack:opus-direct");
        assert!(!opus.disabled);
        assert_eq!(opus.label, "Pack: Opus direct");
        assert_eq!(
            opus.selection,
            json!({"kind": "pack", "packId": "opus-direct"})
        );
        assert!(!choice(&data, "default").disabled);
    }

    #[test]
    fn unavailable_head_disables_pack_despite_usable_second_entry() {
        let data = parse(session_json(catalog_json(json!([
            {"id": "deep", "name": "Deep", "models": [
                {"modelId": "broken-no-slash-head"},
                {"modelId": OPUS, "thinkingLevel": "high"},
            ]},
        ]))));
        assert!(choice(&data, "pack:deep").disabled);
        assert_eq!(
            choice(&data, "pack:deep").label,
            format!("Pack: Deep{UNAVAILABLE_SUFFIX}")
        );
    }

    #[test]
    fn usable_heads_enable_pack_default_and_explicit_choices_with_exact_payloads() {
        let mut payload = catalog_json(json!([
            {"id": "fast", "name": "Fast", "models": [
                {"modelId": FAST, "thinkingLevel": "low"},
                {"modelId": OPUS, "thinkingLevel": "low"},
            ]},
        ]));
        payload["models"] = json!([
            {"id": OPUS, "modelName": "Claude Opus 4.6", "provider": "Anthropic"},
        ]);
        let data = parse(session_json(payload));
        assert!(!choice(&data, "pack:fast").disabled);
        assert_eq!(
            choice(&data, "pack:fast").selection,
            json!({"kind": "pack", "packId": "fast"})
        );
        let default = choice(&data, "default");
        assert!(!default.disabled);
        assert_eq!(default.label, "Factory default");
        let model = choice(&data, OPUS_KEY);
        assert!(!model.disabled);
        assert_eq!(
            model.selection,
            json!({"kind": "model", "modelId": OPUS, "thinkingLevel": "low"})
        );
    }

    #[test]
    fn malformed_thinking_falls_back_without_hiding_models() {
        let mut payload = catalog_json(json!([
            {"id": "fast", "name": "Fast", "models": [{"modelId": FAST, "thinkingLevel": "ultra"}]},
        ]));
        payload["models"] = json!([
            {"id": FAST, "modelName": "Fast", "provider": "Anthropic"},
            {"id": OPUS, "modelName": "Opus", "provider": "Anthropic"},
        ]);
        let data = parse(session_json(payload.clone()));
        // Malformed pack level falls through to the valid session setting.
        assert_eq!(
            choice(&data, format!("model:{FAST}").as_str()).selection["thinkingLevel"],
            json!("high")
        );
        assert_eq!(
            choice(&data, OPUS_KEY).selection["thinkingLevel"],
            json!("high")
        );
        let mut no_settings = session_json(payload);
        no_settings["settings"] = json!({"thinkingLevel": "bogus"});
        let data = parse(no_settings);
        assert_eq!(
            choice(&data, format!("model:{FAST}").as_str()).selection["thinkingLevel"],
            json!("medium")
        );
    }

    #[test]
    fn selected_unavailable_values_render_disabled_keepers() {
        let mut payload = catalog_json(json!([
            {"id": "other", "name": "Other", "models": [{"modelId": FAST}]},
        ]));
        payload["modelSelection"] = json!({"kind": "pack", "packId": "ghost"});
        let ghost = parse(session_json(payload));
        let keeper = choice(&ghost, "pack:ghost");
        assert!(keeper.disabled);
        assert_eq!(keeper.label, "Unavailable pack: ghost");
        assert_eq!(selected_key(&ghost), "pack:ghost");

        let mut payload = catalog_json(json!([]));
        payload["modelSelection"] = json!({"kind": "model"});
        payload["models"] = json!([{"id": OPUS, "modelName": "Opus", "provider": "Anthropic"}]);
        let model = parse(session_json(payload));
        assert_eq!(selected_key(&model), OPUS_KEY);
        assert!(!choice(&model, OPUS_KEY).disabled);

        let mut payload = catalog_json(json!([]));
        payload["modelSelection"] = json!({"kind": "model"});
        let absent = parse(session_json(payload));
        let keeper = choice(&absent, OPUS_KEY);
        assert!(keeper.disabled);
        assert_eq!(keeper.label, format!("Unavailable model: {OPUS}"));
    }

    #[test]
    fn server_unsupported_model_disables_direct_and_pack_head_choices() {
        let mut payload = catalog_json(json!([
            {"id": "unsupported-pack", "name": "Unsupported", "models": [{"modelId": "opencode/o4-mini"}]},
            {"id": "supported-pack", "name": "Supported", "models": [{"modelId": OPUS}]},
        ]));
        payload["defaultModelPackId"] = json!("unsupported-pack");
        payload["modelSelection"] = json!({"kind": "default"});
        payload["models"] = json!([
            {"id": "opencode/o4-mini", "modelName": "O4 Mini", "provider": "OpenCode", "chatSupported": false, "chatSupportReason": "This model does not have a verified controller chat route yet."},
            {"id": OPUS, "modelName": "Opus", "provider": "Anthropic", "chatSupported": true},
        ]);
        let data = parse(session_json(payload));
        let model = choice(&data, "model:opencode/o4-mini");
        assert!(model.disabled);
        assert_eq!(
            model.label,
            format!("Model: O4 Mini · OpenCode{UNAVAILABLE_SUFFIX}: {UNSUPPORTED_CHAT_REASON}")
        );
        assert_eq!(model.reason.as_deref(), Some(UNSUPPORTED_CHAT_REASON));
        let pack = choice(&data, "pack:unsupported-pack");
        assert!(pack.disabled);
        assert_eq!(
            pack.label,
            format!("Pack: Unsupported{UNAVAILABLE_SUFFIX}: {UNSUPPORTED_CHAT_REASON}")
        );
        assert_eq!(pack.reason.as_deref(), Some(UNSUPPORTED_CHAT_REASON));
        assert!(!choice(&data, "pack:supported-pack").disabled);
        assert!(choice(&data, "default").disabled);
        assert_eq!(
            choice(&data, "default").reason.as_deref(),
            Some(UNSUPPORTED_CHAT_REASON)
        );
        assert!(!choice(&data, OPUS_KEY).disabled);
    }

    #[test]
    fn absent_chat_support_keeps_older_catalog_choices_selectable() {
        let mut payload = catalog_json(json!([
            {"id": "fast", "name": "Fast", "models": [{"modelId": OPUS}]},
        ]));
        payload["models"] = json!([
            {"id": OPUS, "modelName": "Opus", "provider": "Anthropic"},
        ]);
        let data = parse(session_json(payload));
        assert!(!choice(&data, OPUS_KEY).disabled);
        assert!(!choice(&data, "pack:fast").disabled);
    }

    #[test]
    fn empty_ack_deserializes_and_confirms_nothing() {
        let response: SavedSelection =
            serde_json::from_value(json!({})).expect("{} ack deserializes");
        assert!(response.model_selection.is_null());
        assert!(!ack_confirmed(&response, Submitted::Default));
        assert!(!ack_confirmed(
            &response,
            Submitted::Pack("fast".to_owned())
        ));
        assert!(!ack_confirmed(&response, Submitted::Model));
        assert!(!ack_confirmed(&response, Submitted::Unknown));
    }

    #[test]
    fn ack_matches_typed_submitted_choice() {
        // Pack: exact non-blank id required; a missing ack id must NOT confirm.
        assert!(ack_confirmed(
            &saved_response("pack", Some("fast")),
            Submitted::Pack("fast".to_owned())
        ));
        assert!(ack_confirmed(
            &saved_response("pack", Some(" fast ")),
            Submitted::Pack("fast".to_owned())
        ));
        assert!(!ack_confirmed(
            &saved_response("pack", Some("deep")),
            Submitted::Pack("fast".to_owned())
        ));
        assert!(!ack_confirmed(
            &saved_response("pack", None),
            Submitted::Pack("fast".to_owned())
        ));
        assert!(!ack_confirmed(
            &saved_response("pack", Some("  ")),
            Submitted::Pack("fast".to_owned())
        ));
        // Model ack confirms only a submitted model choice.
        assert!(ack_confirmed(
            &saved_response("model", None),
            Submitted::Model
        ));
        assert!(!ack_confirmed(
            &saved_response("model", None),
            Submitted::Pack("fast".to_owned())
        ));
        assert!(ack_confirmed(
            &saved_response("model", Some("fast")),
            Submitted::Model
        ));
        // Default intent confirms with ANY non-blank pack: the server may resolve
        // the factory default to a different pack during the PUT.
        assert!(ack_confirmed(
            &saved_response("pack", Some("deep")),
            Submitted::Default
        ));
        assert!(ack_confirmed(
            &saved_response("pack", Some("fast")),
            Submitted::Default
        ));
        assert!(!ack_confirmed(
            &saved_response("pack", None),
            Submitted::Default
        ));
        assert!(!ack_confirmed(
            &saved_response("model", None),
            Submitted::Default
        ));
        assert!(!ack_confirmed(
            &saved_response("default", None),
            Submitted::Pack("fast".to_owned())
        ));
        assert!(!ack_confirmed(
            &saved_response("pack", Some("fast")),
            Submitted::Unknown
        ));
    }

    #[test]
    fn submitted_choice_types_selection_kinds() {
        assert_eq!(
            submitted_choice(&json!({"kind":"default"})),
            Submitted::Default
        );
        assert_eq!(
            submitted_choice(&json!({"kind":"pack","packId":"fast"})),
            Submitted::Pack("fast".to_owned())
        );
        assert_eq!(
            submitted_choice(&json!({"kind":"pack","packId":"  "})),
            Submitted::Unknown
        );
        assert_eq!(
            submitted_choice(&json!({"kind":"model","modelId":OPUS})),
            Submitted::Model
        );
        assert_eq!(
            submitted_choice(&json!({"kind":"weird"})),
            Submitted::Unknown
        );
        assert_eq!(submitted_choice(&Value::Null), Submitted::Unknown);
    }
}
