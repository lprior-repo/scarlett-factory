use dioxus::prelude::*;
use serde_json::Value;

use super::{
    entities::listed,
    information::ModelFields,
    memory::{Limit, Memory, ModelRef},
    section::Section,
    widgets::{
        FieldError, ListingState, Nothing, NumberInput, PageTitle, Switch, use_editor, use_listing,
    },
};
use crate::ui::{Button, Field};

fn use_memory() -> (Memory, Callback<Memory>) {
    let mut session = use_editor().session;
    let memory = session.read().shown().memory.clone();
    let set = use_callback(move |memory| session.write().draft.memory = memory);
    (memory, set)
}

#[component]
fn Card(
    title: &'static str,
    text: &'static str,
    on: bool,
    on_change: EventHandler<bool>,
    children: Element,
) -> Element {
    rsx! {
        section { class: "cms-card", aria_label: title,
            header {
                div { strong { "{title}" } p { class: "muted", "{text}" } }
                Switch { label: title, checked: on, on_change }
            }
            {children}
        }
    }
}

#[component]
pub(super) fn MemorySection() -> Element {
    let mut session = use_editor().session;
    let state = session.read();
    let (memory, set) = use_memory();
    if let Some(id) = &state.shown().memory_ref {
        return rsx! {
            PageTitle { title: "Memory", subtitle: "Configure memory settings for the agent" }
            p { "This agent uses the shared memory {id}." }
            Button { onclick: move |_| session.write().draft.memory_ref = None, "Stop using shared memory" }
        };
    }
    let (enabling, toggling) = (memory.clone(), memory.clone());
    rsx! {
        PageTitle { title: "Memory", subtitle: "Configure memory settings for the agent",
            Switch { label: "Memory", checked: memory.enabled,
                on_change: move |enabled| set.call(Memory { enabled, ..toggling.clone() }),
            }
        }
        FieldError { message: state.problem(Section::Memory, "memory") }
        if memory.enabled {
            ObservationalCard {}
            HistoryCard {}
            RecallCard {}
            ReadOnlyCard {}
        } else {
            Nothing { title: "Memory is not enabled",
                description: "Enable memory to store conversation history, add semantic recall for relevant retrieval, or observational memory for long-term learning.",
                child: rsx! {
                    Button { primary: true, onclick: move |_| set.call(Memory { enabled: true, ..enabling.clone() }), "Enable memory" }
                },
            }
        }
    }
}

#[component]
fn HistoryCard() -> Element {
    let (memory, set) = use_memory();
    let on = memory.last_messages != Some(Limit::Off);
    let count = match memory.last_messages {
        Some(Limit::On(count)) => Some(count),
        _ => None,
    };
    let toggled = memory.clone();
    rsx! {
        Card { title: "Message History", text: "Number of recent messages to include in context", on,
            on_change: move |on| { let mut next = toggled.clone(); next.set_history(on); set.call(next); },
            if on {
                NumberInput { id: "memory-last-messages", label: "Messages", value: count, min: 1.0, placeholder: "40",
                    on_change: move |count: Option<f64>| set.call(Memory { last_messages: count.map(Limit::On), ..memory.clone() }),
                }
            }
        }
    }
}

#[component]
fn RecallCard() -> Element {
    let (memory, set) = use_memory();
    let on = memory.semantic_recall == Some(true);
    let toggled = memory.clone();
    rsx! {
        Card { title: "Semantic Recall", text: "Enable semantic search in memory", on,
            on_change: move |on| set.call(Memory { semantic_recall: Some(on), ..toggled.clone() }),
            if on { RecallFields {} }
        }
    }
}

#[component]
fn RecallFields() -> Element {
    let (memory, set) = use_memory();
    let vectors = use_listing(|| Some("/api/vectors".to_owned()));
    let embedders = use_listing(|| Some("/api/embedders".to_owned()));
    let for_vector = memory.clone();
    let providers = |id: &str| {
        let loaded = embedders.read();
        let Some(Ok(raw)) = loaded.as_ref() else {
            return String::new();
        };
        let provider = raw
            .get("embedders")
            .and_then(Value::as_array)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
            })
            .and_then(|entry| entry.get("provider"))
            .and_then(Value::as_str);
        match provider {
            Some(provider) => provider.to_owned(),
            None => String::new(),
        }
    };
    let vector = match &memory.vector {
        Some(vector) => vector.clone(),
        None => String::new(),
    };
    let embedder = match &memory.embedder {
        Some(embedder) => embedder.clone(),
        None => String::new(),
    };
    let stores = listed(vectors, "vectors");
    let models = listed(embedders, "embedders");
    let unlisted_vector = !vector.is_empty() && !stores.iter().any(|store| store.id == vector);
    let unlisted_embedder =
        !embedder.is_empty() && !models.iter().any(|model| model.id == embedder);
    rsx! {
        div { class: "field-grid",
            ListingState { listing: vectors, what: "vector stores",
                Field { id: "memory-vector", label: "Vector Store",
                    select { id: "memory-vector", value: "{vector}",
                        onchange: move |event| set.call(Memory { vector: Some(event.value()), ..for_vector.clone() }),
                        option { value: "", selected: vector.is_empty(), "Select a vector store" }
                        if unlisted_vector { option { value: "{vector}", selected: true, "{vector}" } }
                        for store in &stores { option { key: "{store.id}", value: "{store.id}", selected: store.id == vector, "{store.name}" } }
                    }
                    if stores.is_empty() { p { class: "muted", "No vector stores are configured." } }
                }
            }
            ListingState { listing: embedders, what: "embedding models",
                Field { id: "memory-embedder", label: "Embedder Model",
                    select { id: "memory-embedder", value: "{embedder}",
                        onchange: move |event| set.call(Memory { embedder: Some(event.value()), ..memory.clone() }),
                        option { value: "", selected: embedder.is_empty(), "Select an embedder model" }
                        if unlisted_embedder { option { value: "{embedder}", selected: true, "{embedder}" } }
                        for model in &models {
                            option { key: "{model.id}", value: "{model.id}", selected: model.id == embedder, {format!("{} ({})", model.name, providers(&model.id))} }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ReadOnlyCard() -> Element {
    let (memory, set) = use_memory();
    rsx! {
        Card { title: "Read Only", text: "Memory is read-only (no new messages stored)", on: memory.read_only == Some(true),
            on_change: move |on| set.call(Memory { read_only: Some(on), ..memory.clone() }),
        }
    }
}

#[component]
fn ObservationalCard() -> Element {
    let (memory, set) = use_memory();
    let on = memory.observational.enabled;
    rsx! {
        Card { title: "Observational Memory", text: "Automatically observe and reflect on conversations to build long-term memory", on,
            on_change: move |on| { let mut next = memory.clone(); next.set_observational(on); set.call(next); },
            if on { ObservationalFields {} }
        }
    }
}

#[component]
fn MemoryModel(
    id: &'static str,
    title: &'static str,
    text: &'static str,
    model: ModelRef,
    on_change: EventHandler<ModelRef>,
) -> Element {
    rsx! {
        div { role: "group", aria_label: title,
            strong { "{title}" }
            p { class: "muted", "{text}" }
            ModelFields { id, provider: model.provider, model: model.name,
                on_change: move |(provider, name)| on_change.call(ModelRef { provider, name }),
            }
        }
    }
}

type Setter = fn(&mut Memory, Option<f64>);

#[component]
fn Amount(
    id: &'static str,
    label: &'static str,
    help: &'static str,
    value: Option<f64>,
    min: f64,
    max: Option<f64>,
    step: f64,
    placeholder: &'static str,
    store: Setter,
) -> Element {
    let (memory, set) = use_memory();
    rsx! {
        NumberInput { id, label, help, value, min, max, step, placeholder,
            on_change: move |value| { let mut next = memory.clone(); store(&mut next, value); set.call(next); },
        }
    }
}

#[component]
fn ObservationalFields() -> Element {
    rsx! {
        ObservationalSettings {}
        ObserverFields {}
        ReflectorFields {}
    }
}

#[component]
fn ObservationalSettings() -> Element {
    let (memory, set) = use_memory();
    let config = &memory.observational;
    let (for_model, for_scope, for_share) = (memory.clone(), memory.clone(), memory.clone());
    let resource = config.scope.as_deref() == Some("resource");
    rsx! {
        MemoryModel { id: "om-model", title: "Model", text: "Model for the observer and reflector agents", model: config.model.clone(),
            on_change: move |model| { let mut next = for_model.clone(); next.observational.model = model; set.call(next); },
        }
        Field { id: "om-scope", label: "Scope",
            p { class: "muted", "Whether observations are scoped per thread or shared across all threads for a resource. Resource scope is deprecated and will be removed in a future release." }
            select { id: "om-scope", value: if resource { "resource" } else { "thread" },
                onchange: move |event| { let mut next = for_scope.clone(); next.observational.scope = Some(event.value()); set.call(next); },
                option { value: "thread", selected: !resource, "Thread" }
                option { value: "resource", selected: resource, "Resource (deprecated)" }
            }
        }
        div { class: "cms-line",
            div { strong { "Share Token Budget" } p { class: "muted", "Share token budget between observation and reflection" } }
            Switch { label: "Share Token Budget", checked: config.share_token_budget == Some(true),
                on_change: move |on| { let mut next = for_share.clone(); next.observational.share_token_budget = Some(on); set.call(next); },
            }
        }
    }
}

#[component]
fn ObserverFields() -> Element {
    let (memory, set) = use_memory();
    let config = &memory.observational;
    let for_observer = memory.clone();
    let buffer = config.observer.buffer_tokens.map(|limit| match limit {
        Limit::Off => 0.0,
        Limit::On(count) => count,
    });
    rsx! {
        h3 { "Observer" }
        MemoryModel { id: "om-observer", title: "Model override", text: "Override the default model for the observer", model: config.observer.model.clone(),
            on_change: move |model| { let mut next = for_observer.clone(); next.observational.observer.model = model; set.call(next); },
        }
        div { class: "cms-grid",
            Amount { id: "om-message-tokens", label: "Message Tokens", help: "Token count of unobserved messages that triggers observation (default: 30000)",
                value: config.observer.message_tokens, min: 1.0, step: 1.0, placeholder: "30000",
                store: |memory, value| memory.observational.observer.message_tokens = value }
            Amount { id: "om-batch", label: "Max Tokens Per Batch", help: "Maximum tokens per batch when observing multiple threads (default: 10000)",
                value: config.observer.max_tokens_per_batch, min: 1.0, step: 1.0, placeholder: "10000",
                store: |memory, value| memory.observational.observer.max_tokens_per_batch = value }
            Amount { id: "om-buffer", label: "Buffer Tokens", help: "Token interval for async buffering (fraction of messageTokens or absolute count, empty to use default 0.2, set 0 to disable)",
                value: buffer, min: 0.0, step: 0.1, placeholder: "0.2",
                store: |memory, value| memory.observational.observer.buffer_tokens = value.map(|count| if count == 0.0 { Limit::Off } else { Limit::On(count) }) }
            Amount { id: "om-activation", label: "Buffer Activation", help: "Ratio (0-1) of buffered observations to activate (default: 0.8)",
                value: config.observer.buffer_activation, min: 0.0, max: 1.0, step: 0.1, placeholder: "0.8",
                store: |memory, value| memory.observational.observer.buffer_activation = value }
            Amount { id: "om-block", label: "Block After", help: "Multiplier or absolute token count for synchronous blocking (default: 1.2)",
                value: config.observer.block_after, min: 0.0, step: 0.1, placeholder: "1.2",
                store: |memory, value| memory.observational.observer.block_after = value }
        }
    }
}

#[component]
fn ReflectorFields() -> Element {
    let (memory, set) = use_memory();
    let config = &memory.observational;
    let for_reflector = memory.clone();
    rsx! {
        h3 { "Reflector" }
        MemoryModel { id: "om-reflector", title: "Model override", text: "Override the default model for the reflector", model: config.reflector.model.clone(),
            on_change: move |model| { let mut next = for_reflector.clone(); next.observational.reflector.model = model; set.call(next); },
        }
        div { class: "cms-grid",
            Amount { id: "om-observation-tokens", label: "Observation Tokens", help: "Token count of observations that triggers reflection (default: 40000)",
                value: config.reflector.observation_tokens, min: 1.0, step: 1.0, placeholder: "40000",
                store: |memory, value| memory.observational.reflector.observation_tokens = value }
            Amount { id: "om-reflector-block", label: "Block After", help: "Multiplier or absolute token count for synchronous blocking (default: 1.2)",
                value: config.reflector.block_after, min: 0.0, step: 0.1, placeholder: "1.2",
                store: |memory, value| memory.observational.reflector.block_after = value }
            Amount { id: "om-reflector-activation", label: "Buffer Activation", help: "Ratio (0-1) controlling when async reflection buffering starts",
                value: config.reflector.buffer_activation, min: 0.0, max: 1.0, step: 0.1, placeholder: "0.8",
                store: |memory, value| memory.observational.reflector.buffer_activation = value }
        }
    }
}
