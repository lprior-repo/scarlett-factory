use dioxus::prelude::*;

use super::super::api;
use super::super::api_transport::LoadError;
use super::super::components::LoadErrorView;
use super::super::models::Trace;

#[component]
pub(super) fn TraceDetail(
    project_id: String,
    trace_id: String,
    on_close: EventHandler<()>,
) -> Element {
    let mut refresh = use_signal(|| 0_u64);
    let request_project_id = project_id.clone();
    let request_trace_id = trace_id.clone();
    let trace = use_resource(move || {
        let _ = refresh();
        let project_id = request_project_id.clone();
        let trace_id = request_trace_id.clone();
        async move { api::get_trace(&project_id, &trace_id).await }
    });
    let snapshot = if trace.state()() == UseResourceState::Pending {
        None
    } else {
        trace.read().clone()
    };

    rsx! {
        div { class: "screen-dialog", role: "dialog", aria_modal: "true", aria_labelledby: "trace-title",
            header { class: "panel-header",
                h2 { id: "trace-title", "Trace {trace_id}" }
                button {
                    r#type: "button",
                    aria_label: "Close trace",
                    onclick: move |_| on_close.call(()),
                    "Close"
                }
            }
            match snapshot {
                None => rsx! { p { class: "screen-loading", role: "status", "Loading trace…" } },
                Some(Err(error)) => rsx! {
                    TraceLoadError { error, retry: move |_| refresh += 1 }
                },
                Some(Ok(trace)) => rsx! { TraceSpans { trace } },
            }
        }
    }
}

#[component]
fn TraceLoadError(error: LoadError, retry: EventHandler<()>) -> Element {
    rsx! {
        LoadErrorView {
            message: format!("Failed to load trace: {error}"),
            retry,
        }
    }
}

#[component]
fn TraceSpans(trace: Trace) -> Element {
    rsx! {
        p { "{trace.spans.len()} spans" }
        if trace.spans.is_empty() {
            p { class: "screen-empty", "This trace has no spans." }
        } else {
            ol { class: "trace-spans",
                for (index, span) in trace.spans.iter().enumerate() {
                    li { key: "{span_span_key(span, index)}",
                        details {
                            summary { "{span_label(span, index)}" }
                            pre { class: "screen-json", "{span_payload(span)}" }
                        }
                    }
                }
            }
        }
    }
}

fn span_span_key(span: &serde_json::Value, index: usize) -> String {
    span.get("spanId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| index.to_string())
}

fn span_label(span: &serde_json::Value, index: usize) -> String {
    let name = span
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Span");
    let id = span
        .get("spanId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| "unknown");
    format!("{} — {} ({})", index + 1, name, id)
}

fn span_payload(span: &serde_json::Value) -> String {
    serde_json::to_string_pretty(span).unwrap_or_else(|_| span.to_string())
}
