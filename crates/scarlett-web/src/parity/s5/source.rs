use dioxus::prelude::*;

use super::client::ApiError;
use super::model::source::{self, SourceKind, SourceState};
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};

#[component]
pub fn SourceScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<Option<String>, ApiError>>);
    let loader = context.source_loader.clone();
    use_effect(move || {
        let _ = revision();
        let loader = loader.clone();
        spawn(async move {
            let result = match loader {
                Some(loader) => loader.load().await,
                None => Err(ApiError::transport(
                    "The native YAML source loader is not configured.",
                )),
            };
            data.set(Some(result));
        });
    });
    let loaded = data();
    let state = loaded
        .as_ref()
        .map(|result| source::classify(result.clone()));
    rsx! {
        EvidenceShell { context: context.clone(), active: Some(EvidenceTab::Source), stages: None,
            h1 { "Graph Source" }
            span { "{SourceKind::NativeYaml.label()}" }
            match state {
                None => rsx! { shell::Loading { label: "Loading graph source…" } },
                Some(SourceState::Loading) => rsx! { shell::Loading { label: "Loading graph source…" } },
                Some(SourceState::Empty) => rsx! { shell::Empty { title: "No graph source", description: "No graph source available for this run." } },
                Some(SourceState::Error(_)) => {
                    let error = loaded.as_ref().and_then(Result::as_ref).err().expect("error state has an API error");
                    let (title, description) = source::error_copy(error.status);
                    rsx! { shell::Failure { title: title.to_owned(), message: description, on_retry: move |_| shell::retry(&mut revision) } }
                }
                Some(SourceState::Ready(body)) => rsx! {
                    SourceFile { source: body }
                }
            }
        }
    }
}

#[component]
fn SourceFile(source: String) -> Element {
    let mut expanded = use_signal(|| true);
    let mut copied = use_signal(|| None::<Result<(), String>>);
    let copy_source = source.clone();
    rsx! {
        section { class: "s5-source-file",
            button { r#type: "button", aria_expanded: expanded(), onclick: move |_| expanded.toggle(), "{SourceKind::NativeYaml.filename()}" }
            if expanded() {
                button {
                    r#type: "button",
                    onclick: move |_| {
                        let source = copy_source.clone();
                        spawn(async move { copied.set(Some(shell::copy_text(&source).await)); });
                    },
                    "Copy YAML"
                }
                if let Some(result) = copied() {
                    span { role: if result.is_ok() { "status" } else { "alert" }, if result.is_ok() { "Copied" } else { "Couldn't copy graph source." } }
                }
                pre { class: "s5-source", "{source}" }
            }
        }
    }
}
