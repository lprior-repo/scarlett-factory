use super::super::api::decision_search;
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    decision_id: String,
    contract: String,
    coverage: String,
    matches: Vec<Hit>,
    history: Vec<Revision>,
    working_diff: Option<Diff>,
    unavailable: Vec<String>,
    context: Budget,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Budget {
    ordering: String,
    missed_evidence: usize,
    estimated_tokens_saved: usize,
    budget_bytes: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    source: String,
    line: usize,
    reason: String,
    excerpt: String,
    evidence_ref: String,
    edges: BTreeMap<String, Vec<String>>,
    signature: Option<String>,
    expected_gain: u32,
    cost: u64,
}

#[derive(Deserialize)]
struct Revision {
    source: String,
    reason: String,
    excerpt: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Diff {
    source: String,
    excerpt: Option<String>,
    evidence_ref: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    content: String,
    offset: usize,
    next_offset: Option<usize>,
}

fn search_data(pattern: &str, path: &str, symbol: &str, syntax: &str, required: &str, bytes: usize) -> Value {
    let mut data = json!({
        "decisionPackage":true, "pattern":pattern, "contextBytes":bytes,
        "mandatoryPaths":required.lines().map(str::trim).filter(|path| !path.is_empty()).collect::<Vec<_>>()
    });
    for (field, value) in [("path", path), ("symbolName", symbol), ("structuralPattern", syntax)] {
        if !value.trim().is_empty() { data[field] = json!(value.trim()); }
    }
    data
}

#[component]
fn Evidence(project: String, workspace: String, reference: String, pattern: String) -> Element {
    let mut page = use_signal(|| None::<Page>);
    let mut failure = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);
    let load = EventHandler::new(move |offset: usize| {
        if *pending.peek() { return; }
        pending.set(true);
        failure.set(None);
        let data = json!({"decisionPackage":true,"pattern":pattern,"evidenceRef":reference,"offset":offset});
        let project = project.clone();
        let workspace = workspace.clone();
        spawn(async move {
            match decision_search::<Page>(&project, &workspace, data).await {
                Ok(result) => page.set(Some(result)),
                Err(error) => failure.set(Some(error.to_string())),
            }
            pending.set(false);
        });
    });
    rsx! {
        div { class: "mt-2 text-xs",
            if let Some(view) = page.read().as_ref() {
                pre { class: "max-h-80 overflow-auto whitespace-pre-wrap break-words bg-background p-2", "{view.content}" }
                div { class: "flex gap-3 py-1",
                    if view.offset > 0 {
                        button { disabled: *pending.read(), onclick: {
                            let offset = view.offset.saturating_sub(4096);
                            move |_| load.call(offset)
                        }, "Previous page" }
                    }
                    if let Some(next) = view.next_offset {
                        button { disabled: *pending.read(), onclick: move |_| load.call(next), "Next page" }
                    }
                    button { disabled: *pending.read(), onclick: move |_| page.set(None), "Hide evidence" }
                }
            } else {
                button { class: "underline", disabled: *pending.read(), onclick: move |_| load.call(0), "Read full evidence" }
            }
            if *pending.read() { span { role: "status", " Loading evidence…" } }
            if let Some(error) = failure.read().as_ref() { p { role: "alert", "{error}" } }
        }
    }
}

#[component]
pub(super) fn DecisionSearch(project: String, workspace: String, onopen: EventHandler<String>) -> Element {
    let mut pattern = use_signal(String::new);
    let mut path = use_signal(String::new);
    let mut syntax = use_signal(String::new);
    let mut symbol = use_signal(String::new);
    let mut required = use_signal(String::new);
    let mut bytes = use_signal(|| 24576_usize);
    let mut pending = use_signal(|| false);
    let mut result = use_signal(|| None::<(String, Package)>);
    let mut failure = use_signal(|| None::<String>);
    let project_id = project.clone();
    let workspace_id = workspace.clone();
    rsx! {
        section { class: "min-w-0 p-4 text-sm", aria_label: "Code search",
            form { class: "space-y-2", onsubmit: move |event| {
                event.prevent_default();
                let query = pattern.peek().clone();
                if *pending.peek() || query.trim().is_empty() { return; }
                let data = search_data(&query, &path.peek(), &symbol.peek(), &syntax.peek(), &required.peek(), *bytes.peek());
                let project = project_id.clone();
                let workspace = workspace_id.clone();
                failure.set(None);
                result.set(None);
                pending.set(true);
                spawn(async move {
                    match decision_search::<Package>(&project, &workspace, data).await {
                        Ok(package) => result.set(Some((query, package))),
                        Err(error) => failure.set(Some(error.to_string())),
                    }
                    pending.set(false);
                });
            },
                div { class: "flex gap-2",
                    input { class: "min-w-0 flex-1 rounded border border-line bg-background px-3 py-2", r#type: "search", aria_label: "Search code", placeholder: "Literal or decision", autofocus: true, value: pattern.read().clone(), oninput: move |evt| pattern.set(evt.value()) }
                    button { class: "inline-flex items-center gap-2 rounded border border-line px-3", r#type: "submit", disabled: *pending.read() || pattern.read().trim().is_empty(), {crate::ui::Icon::Search.draw()} "Search" }
                }
                details {
                    summary { class: "cursor-pointer text-xs", "Scope and context" }
                    div { class: "mt-2 grid gap-2 sm:grid-cols-2",
                        input { class: "min-w-0 rounded border border-line bg-background p-2", aria_label: "Path or glob", placeholder: "Path or glob", value: path.read().clone(), oninput: move |evt| path.set(evt.value()) }
                        input { class: "min-w-0 rounded border border-line bg-background p-2", aria_label: "Rust symbol", placeholder: "Rust symbol", value: symbol.read().clone(), oninput: move |evt| symbol.set(evt.value()) }
                        textarea { class: "min-w-0 rounded border border-line bg-background p-2", aria_label: "Rust item", placeholder: "Rust item", value: syntax.read().clone(), oninput: move |evt| syntax.set(evt.value()) }
                        textarea { class: "min-w-0 rounded border border-line bg-background p-2", aria_label: "Required files", placeholder: "Required files, one per line", value: required.read().clone(), oninput: move |evt| required.set(evt.value()) }
                        label { "Context bytes "
                            input { class: "w-24 rounded border border-line bg-background p-1", r#type: "number", min: "2048", max: "45056", value: "{bytes}", oninput: move |evt| if let Ok(n) = evt.value().parse() { bytes.set(n); } }
                        }
                    }
                }
            }
            if *pending.read() { {super::loading_state("Searching code…")} }
            if let Some(error) = failure.read().as_ref() { p { class: "py-3 text-coral", role: "alert", "{error}" } }
            if let Some((query, package)) = result.read().as_ref() {
                div { key: "{package.decision_id}", class: "mt-4 break-words",
                    h2 { class: "font-medium", "{package.contract}" }
                    p { class: "my-2 text-xs", "{package.coverage}" }
                    p { class: "text-xs", "{package.context.budget_bytes} bytes · {package.context.ordering} · {package.context.missed_evidence} omitted · ~{package.context.estimated_tokens_saved} tokens saved" }
                    p { class: "mt-1 text-xs", "Unavailable: " {package.unavailable.join(", ")} }
                    if package.matches.is_empty() { {super::empty_state("No matching evidence", "No sources selected within this budget.")} }
                    for hit in &package.matches {
                        article { key: "{hit.source}:{hit.line}", class: "mt-3 border-t border-line pt-3",
                            button { class: "break-all font-mono underline", onclick: {
                                let source = hit.source.clone();
                                move |_| onopen.call(source.clone())
                            }, "{hit.source}:{hit.line}" }
                            p { class: "my-1 text-xs", "{hit.reason} · gain {hit.expected_gain} / cost {hit.cost}" }
                            if let Some(sig) = &hit.signature { code { "{sig}" } }
                            pre { class: "my-2 overflow-x-auto bg-background p-2 text-xs", "{hit.excerpt}" }
                            for (name, values) in &hit.edges {
                                if !values.is_empty() {
                                    dl { class: "mt-2 text-xs", dt { class: "font-medium capitalize", "{name}" }
                                        for value in values { dd { class: "break-all font-mono", "{value}" } }
                                    }
                                }
                            }
                            Evidence { reference: hit.evidence_ref.clone(), pattern: query.clone(), project: project.clone(), workspace: workspace.clone() }
                        }
                    }
                    if let Some(diff) = &package.working_diff {
                        h3 { class: "mt-4 font-medium", "{diff.source}" }
                        if let Some(patch) = &diff.excerpt { pre { class: "overflow-x-auto text-xs", "{patch}" } }
                        Evidence { reference: diff.evidence_ref.clone(), pattern: query.clone(), project: project.clone(), workspace: workspace.clone() }
                    }
                    if !package.history.is_empty() {
                        h3 { class: "mt-4 font-medium", "Change history" }
                        for entry in &package.history {
                            p { class: "mt-2 text-xs", "{entry.excerpt}" }
                            p { class: "break-all font-mono text-xs", "{entry.source} · {entry.reason}" }
                        }
                    }
                }
            }
        }
    }
}
