use dioxus::prelude::*;

use super::client::{ApiError, Stage};
use super::model::logs::{self, Level};
use super::shell::{self, EvidenceShell, EvidenceTab, ScreenContext};

#[derive(Clone, Debug)]
struct LogsData {
    raw: Option<String>,
    running: bool,
    stages: Vec<Stage>,
}

#[component]
pub fn LogsScreen(context: ScreenContext) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut generation = use_signal(|| 0u64);
    let mut data = use_signal(|| None::<Result<LogsData, ApiError>>);
    let mut refresh_error = use_signal(|| None::<ApiError>);
    let mut search = use_signal(String::new);
    let mut levels = use_signal(|| Level::ALL.to_vec());
    let mut copied = use_signal(|| None::<Result<(), String>>);
    let run = context.run();
    use_effect(move || {
        let _ = revision();
        let request_generation = generation.peek().wrapping_add(1);
        *generation.write() = request_generation;
        let run = run.clone();
        spawn(async move {
            let (raw, info, stages) =
                futures::future::join3(run.logs(), run.run(), run.stages()).await;
            if *generation.peek() != request_generation {
                return;
            }
            let result = match (raw, info, stages) {
                (Ok(raw), Ok(info), Ok(stages)) => Ok(LogsData {
                    raw,
                    running: info.running(),
                    stages,
                }),
                (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => Err(error),
            };
            let running = result.as_ref().is_ok_and(|data| data.running)
                || data
                    .peek()
                    .as_ref()
                    .is_some_and(|current| current.as_ref().is_ok_and(|data| data.running));
            match result {
                Ok(next) => {
                    refresh_error.set(None);
                    data.set(Some(Ok(next)));
                }
                Err(error) if data.peek().as_ref().is_some_and(Result::is_ok) => {
                    refresh_error.set(Some(error))
                }
                Err(error) => data.set(Some(Err(error))),
            }
            if running {
                gloo_timers::future::TimeoutFuture::new(5_000).await;
                if *generation.peek() == request_generation {
                    shell::retry(&mut revision);
                }
            }
        });
    });
    let loaded = data();
    let stages = loaded
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|data| data.stages.clone());
    let filtering = !search().is_empty() || levels().len() != Level::ALL.len();
    rsx! {
        EvidenceShell { context: context.clone(), active: Some(EvidenceTab::Logs), stages: stages.map(Ok),
            h1 { "Run Logs" }
            div { class: "run-outputs-log-controls",
                label { r#for: "run-outputs-log-search", "Search logs" }
                input {
                    id: "run-outputs-log-search",
                    name: "log-search",
                    r#type: "search",
                    placeholder: "Search logs",
                    autocomplete: "off",
                    spellcheck: "false",
                    value: "{search}",
                    oninput: move |event| search.set(event.value())
                }
                div { class: "run-outputs-log-levels", aria_label: "Log levels",
                    for level in Level::ALL {
                        button {
                            r#type: "button",
                            aria_pressed: levels().contains(&level),
                            onclick: move |_| {
                                let mut selected = levels();
                                if let Some(index) = selected.iter().position(|item| *item == level) {
                                    selected.remove(index);
                                } else {
                                    selected.push(level);
                                    selected.sort_by_key(|level| {
                                        Level::ALL
                                            .iter()
                                            .position(|candidate| candidate == level)
                                            .unwrap_or(usize::MAX)
                                    });
                                }
                                levels.set(selected);
                            },
                            "{level.as_str()}"
                        }
                    }
                }
                span { role: "status", "{logs::level_summary(&levels())}" }
                if filtering {
                    button { r#type: "button", onclick: move |_| { search.set(String::new()); levels.set(Level::ALL.to_vec()); }, "Clear" }
                }
            }
            if let Some(error) = refresh_error() {
                if loaded.as_ref().and_then(|result| result.as_ref().ok()).is_some_and(|data| data.running) {
                    span { role: "status", "Reconnecting" }
                }
                shell::Notice { message: logs::copy_error(error.status).to_owned(), error: true, on_retry: Some(EventHandler::new(move |_| shell::retry(&mut revision))) }
            }
            match loaded.as_ref() {
                None => rsx! { shell::Loading { label: "Loading log…" } },
                Some(Err(error)) => rsx! { shell::Failure { title: logs::copy_error(error.status).to_owned(), message: shell::error_text(error, "Couldn't load run log."), on_retry: move |_| shell::retry(&mut revision) } },
                Some(Ok(data)) => {
                    if data.raw.is_none() {
                        rsx! { shell::Empty { title: "No run log yet", description: "The worker hasn't written any tracing output for this run." } }
                    } else {
                    let raw = data.raw.clone().unwrap_or_default();
                    let copy_raw = raw.clone();
                    let records = logs::records(&raw);
                    let shown = logs::filtered(&records, &levels(), &search());
                    let shown_lines: usize = shown.iter().map(|record| record.lines.len()).sum();
                    let total_lines: usize = records.iter().map(|record| record.lines.len()).sum();
                    rsx! {
                        div { class: "run-outputs-log-summary",
                            span { role: "status", "{logs::counter(shown_lines, total_lines, &raw, &levels(), &search())}" }
                            button {
                                r#type: "button",
                                onclick: move |_| {
                                    let raw = copy_raw.clone();
                                    spawn(async move { copied.set(Some(shell::copy_text(&raw).await)); });
                                },
                                "Copy run log"
                            }
                            if let Some(result) = copied() {
                                span { role: if result.is_ok() { "status" } else { "alert" }, if result.is_ok() { "Copied" } else { "Couldn't copy run log." } }
                            }
                        }
                        if shown.is_empty() {
                            p { role: "status", "No lines match these filters." }
                        } else {
                            pre { class: "run-outputs-log-output", aria_live: "polite",
                                for (record_index, record) in shown.iter().enumerate() {
                                    for (line_index, line) in record.lines.iter().enumerate() {
                                        div { key: "{record_index}-{line_index}", "{line}" }
                                    }
                                }
                            }
                        }
                    }
                    }
                }
            }
        }
    }
}
