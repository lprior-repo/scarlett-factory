use dioxus::prelude::*;

use super::client::{ApiError, Stage};
use super::model::source::{self, SourceKind};
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};

#[derive(Clone, Debug)]
struct SourceData {
    body: Option<String>,
}

#[component]
pub fn SourceScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<SourceData, ApiError>>);
    let mut stage_data = use_signal(|| None::<Result<Vec<Stage>, ApiError>>);
    let mut refresh_error = use_signal(|| None::<ApiError>);
    let loader = context.source_loader.clone();
    let run = context.run();
    use_effect(move || {
        let _ = revision();
        let request_generation = generation.peek().wrapping_add(1);
        *generation.write() = request_generation;
        let loader = loader.clone();
        let run = run.clone();
        spawn(async move {
            let load_source = async move {
                match loader {
                    Some(loader) => loader.load().await,
                    None => Err(ApiError::transport(
                        "The native YAML source loader is not configured.",
                    )),
                }
            };
            let (source, stages) = futures::future::join(load_source, run.stages()).await;
            if *generation.peek() != request_generation {
                return;
            }
            stage_data.set(Some(stages));
            let update = {
                let current = data.peek();
                shell::apply_generation(
                    *generation.peek(),
                    request_generation,
                    &current,
                    source.map(|body| SourceData { body }),
                )
            };
            if let Some((next, error)) = update {
                data.set(next);
                refresh_error.set(error);
            }
        });
    });
    let loaded = data();
    rsx! {
        EvidenceShell { context: context.clone(), active: Some(EvidenceTab::Source), stages: stage_data(),
            h1 { "Graph Source" }
            span { "{SourceKind::NativeYaml.label()}" }
            button { r#type: "button", onclick: move |_| shell::retry(&mut revision), "Refresh source" }
            if let Some(error) = refresh_error() {
                shell::Notice { message: {
                    let (title, description) = source::error_copy(error.status);
                    format!("{title}: {description}")
                }, error: true, on_retry: Some(EventHandler::new(move |_| shell::retry(&mut revision))) }
            }
            match loaded.as_ref() {
                None => rsx! { shell::Loading { label: "Loading graph source…" } },
                Some(Err(error)) => {
                    let (title, description) = source::error_copy(error.status);
                    rsx! { shell::Failure { title: title.to_owned(), message: description, on_retry: move |_| shell::retry(&mut revision) } }
                }
                Some(Ok(SourceData { body: Some(body), .. })) if !body.trim().is_empty() => rsx! { SourceFile { source: body.clone() } },
                Some(Ok(SourceData { .. })) => rsx! { shell::Empty { title: "No graph source", description: "No graph source available for this run." } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(body: &str) -> Option<Result<SourceData, ApiError>> {
        Some(Ok(SourceData {
            body: Some(body.to_owned()),
        }))
    }

    #[test]
    fn source_refresh_error_retains_last_success_and_reports_separately() {
        let current = data("workflow: current");
        let error = ApiError::transport("offline");
        let (next, refresh_error) =
            shell::apply_generation(2, 2, &current, Err(error.clone())).unwrap();
        assert_eq!(
            next.unwrap().unwrap().body.as_deref(),
            Some("workflow: current")
        );
        assert_eq!(refresh_error, Some(error));
    }

    #[test]
    fn source_out_of_order_response_cannot_replace_newer_generation() {
        let current = data("workflow: new");
        assert!(
            shell::apply_generation(
                2,
                1,
                &current,
                Ok(SourceData {
                    body: Some("workflow: old".to_owned()),
                })
            )
            .is_none()
        );
    }
}

#[component]
fn SourceFile(source: String) -> Element {
    let mut expanded = use_signal(|| true);
    let mut copied = use_signal(|| None::<Result<(), String>>);
    let copy_source = source.clone();
    rsx! {
        section { class: "run-outputs-source-file",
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
                pre { class: "run-outputs-source", "{source}" }
            }
        }
    }
}
