use std::rc::Rc;

use dioxus::prelude::*;
use serde_json::Value;

use crate::{api, shell::ErrorNotice};

mod answer;
mod cancel;
mod pause;
pub(crate) mod picker;
mod preview;
mod shadow;
mod start;
mod timeline;

use cancel::{CancelRun, cancellable_execution};
use picker::{ProjectPicker, RunPicker};
use preview::YamlPreview;

const NATIVE_STYLES: &str = r#"
.native-inspector { background: var(--panel); color: var(--text); border: 1px solid var(--rule); border-radius: 16px; padding: clamp(16px, 3vw, 32px); margin: 24px 0; min-width: 0; line-height: 1.55; box-shadow: 0 4px 20px #17203308; }
.native-inspector *, .native-inspector *::before, .native-inspector *::after { box-sizing: border-box; }
.native-inspector h2 { margin: 0 0 12px; font-size: 1.5rem; }
.native-inspector h3 { margin: 28px 0 12px; font-size: 1.1rem; overflow-wrap: anywhere; }
.native-inspector p { margin: 12px 0; overflow-wrap: anywhere; }
.native-inspector label { display: inline-block; margin: 8px 10px 8px 0; font-weight: 600; }
.native-inspector button, .native-inspector select { margin: 6px 10px 6px 0; max-width: 100%; min-height: 40px; }
.native-inspector button { white-space: normal; }
.native-inspector select { background: var(--panel); color: var(--text); }
.native-inspector :is(button, input, select, textarea, summary, a, table, pre):focus-visible { outline: 3px solid var(--accent); outline-offset: 3px; }
.native-inspector > a { display: inline-block; margin: 10px 0; }
.native-inspector form { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 12px 16px; align-items: center; padding: 20px; margin: 24px 0; background: var(--soft); border: 1px solid var(--rule); border-radius: 12px; }
.native-inspector form label { margin: 0; }
.native-inspector form input { width: min(100%, 44ch); min-width: 0; padding: 10px 12px; font: 0.95rem ui-monospace, SFMono-Regular, Consolas, monospace; }
.native-inspector form button { grid-column: 2; justify-self: start; margin: 0; }
.native-inspector #native-yaml-editor { margin: 20px 0; padding: 18px; border: 1px solid var(--rule); border-radius: 12px; background: var(--soft); }
.native-inspector #native-yaml-editor summary { cursor: pointer; font-weight: 650; padding: 4px 0; }
.native-inspector #native-yaml-source { display: block; width: 100%; min-height: 380px; padding: 16px; margin: 0 0 14px; resize: vertical; tab-size: 2; white-space: pre; overflow-wrap: normal; overflow: auto; font: 0.9rem/1.55 ui-monospace, SFMono-Regular, Consolas, monospace; color: var(--text); background: var(--panel); border: 1px solid var(--stroke); border-radius: 10px; }
.native-inspector #native-yaml-diagram { display: block; margin-top: 18px; border-radius: 12px; background: #101827; }
.native-inspector #native-run-table { display: block; width: 100%; overflow-x: auto; border-collapse: collapse; margin: 18px 0; border: 1px solid var(--rule); border-radius: 10px; }
.native-inspector #native-run-table caption { text-align: left; font-weight: 650; padding: 12px 16px; }
.native-inspector #native-run-table :is(th, td) { text-align: left; padding: 12px 16px; white-space: nowrap; border-bottom: 1px solid var(--rule); }
.native-inspector #native-run-table th { background: var(--soft); font-size: 0.85rem; }
.native-inspector #native-run-table button { margin: 0; font-family: ui-monospace, SFMono-Regular, Consolas, monospace; white-space: nowrap; }
.native-inspector .workflow-run-meta { gap: 10px 24px; margin: 20px 0; }
.native-inspector pre { max-width: 100%; overflow-x: auto; padding: 16px; border-radius: 10px; background: var(--soft); }
.native-inspector [role='group'] { padding: 16px; margin: 14px 0; border: 1px solid var(--stroke); border-radius: 10px; background: var(--soft); }
.native-inspector .native-answer-value { display: block; width: 100%; min-height: 6em; resize: vertical; padding: 10px; font: inherit; }
.native-inspector [role='alert'] { color: var(--error); }
.native-inspector [role='status']:empty { display: none; }
@media (max-width: 640px) {
 .native-inspector form { grid-template-columns: minmax(0, 1fr); padding: 14px; }
 .native-inspector form button { grid-column: 1; }
 .native-inspector #native-yaml-editor { padding: 12px; }
 .native-inspector .workflow-run-meta { grid-template-columns: minmax(0, 1fr); }
 .native-inspector .workflow-run-meta dd { margin: 0 0 10px; }
}
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
enum TargetError { Project, Run }

impl TargetError {
    fn message(self) -> &'static str {
        match self {
            Self::Project => "Enter the UUID of a registered Factory project.",
            Self::Run => "Enter a run UUID in the form xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx.",
        }
    }
}

#[derive(Clone, PartialEq)]
struct RunTarget {
    project: String,
    run: String,
}

impl RunTarget {
    fn parse(project: &str, run: &str) -> Result<Self, TargetError> {
        let project = project.trim();
        let run = run.trim();
        if !valid_uuid(project) {
            return Err(TargetError::Project);
        }
        if !valid_uuid(run) {
            return Err(TargetError::Run);
        }
        Ok(Self {
            project: project.to_ascii_lowercase(),
            run: run.to_ascii_lowercase(),
        })
    }

    fn path(&self) -> String {
        format!(
            "/api/flow/{}/runs/{}",
            api::encode(&self.project),
            api::encode(&self.run)
        )
    }
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

#[component]
pub(super) fn NativeInspector(#[props(default)] initial_project: Option<String>) -> Element {
    let mut project = use_signal(|| initial_project.clone().unwrap_or_default());
    let mut run = use_signal(String::new);
    let mut selected = use_signal(|| None::<RunTarget>);
    let mut error = use_signal(|| None::<TargetError>);
    rsx! {
        section { class: "native-inspector", aria_labelledby: "native-run-heading",
            style { "{NATIVE_STYLES}" }
            h2 { id: "native-run-heading", "Native workflow run" }
            p { id: "native-project-help", "Only registered Factory projects are accessible here. Standalone project labels are not supported." }
            if initial_project.is_none() {
                ProjectPicker { project, onproject: move |value: String| {
                    project.set(value); run.set(String::new()); selected.set(None); error.set(None);
                } }
            }
            if valid_uuid(&project.read()) {
                div { key: "{project}",
                    YamlPreview { project, onselect: move |target: RunTarget| {
                        project.set(target.project.clone()); run.set(target.run.clone());
                        error.set(None); selected.set(Some(target));
                    } }
                    RunPicker { project: project(), onselect: move |target: RunTarget| {
                        project.set(target.project.clone()); run.set(target.run.clone());
                        error.set(None); selected.set(Some(target));
                    } }
                }
            }
            form {
                onsubmit: move |event| {
                    event.prevent_default();
                    match RunTarget::parse(&project.read(), &run.read()) {
                        Ok(target) => { error.set(None); selected.set(Some(target)); }
                        Err(message) => { selected.set(None); error.set(Some(message)); }
                    }
                },
                if initial_project.is_none() {
                    label { r#for: "native-project-id", "Factory project UUID" }
                    input { id: "native-project-id", name: "project", required: true,
                        aria_invalid: if error() == Some(TargetError::Project) { "true" } else { "false" },
                        aria_describedby: if error() == Some(TargetError::Project) { "native-project-help native-inspect-error" } else { "native-project-help" }, maxlength: 36,
                        value: "{project}", oninput: move |event| {
                            project.set(event.value()); selected.set(None); error.set(None);
                        } }
                }
                label { r#for: "native-run-id", "Run UUID" }
                input { id: "native-run-id", name: "run", required: true,
                    aria_invalid: if error() == Some(TargetError::Run) { "true" } else { "false" },
                    aria_describedby: if error() == Some(TargetError::Run) { "native-inspect-error" } else { "" },
                    maxlength: 36, value: "{run}", oninput: move |event| {
                        run.set(event.value()); selected.set(None); error.set(None);
                    } }
                button { r#type: "submit", "Inspect native run" }
            }
            if let Some(error) = error() {
                p { id: "native-inspect-error", role: "alert", {error.message()} }
            }
            if let Some(target) = selected() {
                NativeRun { key: "{target.path()}", target }
            }
        }
    }
}

#[component]
fn NativeRun(target: RunTarget) -> Element {
    let path = target.path();
    let request_project = target.project.clone();
    let mut execution = use_signal(|| None::<i32>);
    let mut revision = use_signal(|| 0_u64);
    let report = use_resource(move || {
        let selected = execution();
        let revision = revision();
        let path = execution_path(&path, selected);
        let project = request_project.clone();
        async move {
            (
                selected,
                revision,
                api::get_project::<Value>(&path, &project).await.map(Rc::new).map_err(|_| ()),
            )
        }
    });
    let diagram = execution_path(&format!("{}/diagram", target.path()), execution());
    rsx! {
        h3 { "Run {target.run}" }
        p { "Project: {target.project}" }
        button { id: "native-refresh", r#type: "button", onclick: move |_| {
            if let Some(next) = revision().checked_add(1) { revision.set(next); }
        }, "Refresh native run" }
        if execution().is_some() {
            button { r#type: "button", onclick: move |_| execution.set(None), "Show current execution" }
        }
        match &*report.read() {
            Some((selected, loaded_revision, result)) if report.finished() && *selected == execution() && *loaded_revision == revision() => match result {
            Err(()) => rsx! { ErrorNotice { message: "Could not load this native run. Check access and the project ID and run UUID.".to_owned() } },
            Ok(value) => rsx! {
                ExecutionSelector { options: execution_options(value), execution }
                match cancellable_execution(value) {
                    Ok(Some(current)) if selected.is_none_or(|id| id == current) => rsx! {
                        CancelRun { key: "{current}-{loaded_revision}", target: target.clone(), execution: current }
                        if let Some(paused) = value.get("paused").and_then(Value::as_bool) {
                            pause::PauseRun { target: target.clone(), execution: current, paused, on_changed: move |_| {
                                if let Some(next) = revision().checked_add(1) { revision.set(next); }
                            } }
                        }
                        {answer::questions(value, &target, current, *loaded_revision)}
                    },
                    Ok(Some(_)) => rsx! { ErrorNotice { message: "Execution selection changed. Refresh the run.".to_owned() } },
                    Ok(None) => rsx! {},
                    Err(message) => rsx! { ErrorNotice { message: message.to_owned() } },
                }

                if diagram_available(value) {
                    a { href: diagram, target: "_blank", rel: "noopener noreferrer", "Open run diagram (new tab)" }
                } else {
                    p { "Diagram unavailable because the run history is incomplete or invalid." }
                }
                {report_contents(value, *loaded_revision)}
                if let Some(id) = value["execution"].as_i64().and_then(|v| i32::try_from(v).ok()) {
                    shadow::ShadowComparison { key: "{id}-{loaded_revision}", target: target.clone(), execution: id }
                }
            },
            },
            _ => rsx! { p { role: "status", "Loading native workflow run…" } },
        }
    }
}

fn execution_path(path: &str, execution: Option<i32>) -> String {
    match execution {
        Some(execution) => format!("{path}?execution={execution}"),
        None => path.to_owned(),
    }
}

fn execution_options(report: &Value) -> Vec<i32> {
    let current = report.get("current_execution").and_then(Value::as_i64);
    let mut options: Vec<i32> = match report.get("executions").and_then(Value::as_array) {
        Some(entries) => entries
            .iter()
            .take(32)
            .filter_map(|entry| {
                let id = i32::try_from(entry.get("execution")?.as_i64()?).ok()?;
                (id >= 0 && current.is_some_and(|current| i64::from(id) <= current)).then_some(id)
            })
            .collect(),
        None => Vec::new(),
    };
    if let Some(current) = current
        .and_then(|id| i32::try_from(id).ok())
        .filter(|id| *id >= 0)
    {
        options.push(current);
    }
    options.sort_unstable();
    options.dedup();
    options
}

#[component]
fn ExecutionSelector(options: Vec<i32>, mut execution: Signal<Option<i32>>) -> Element {
    let allowed = options.clone();
    let selected = execution().map_or_else(String::new, |id| id.to_string());
    rsx! {
        label { r#for: "native-execution", "Execution attempt" }
        select {
            id: "native-execution", value: selected,
            onchange: move |event| {
                let value = event.value();
                if value.is_empty() {
                    execution.set(None);
                } else if let Ok(id) = value.parse::<i32>() {
                    if allowed.contains(&id) { execution.set(Some(id)); }
                }
            },
            option { value: "", selected: execution().is_none(), "Current execution (latest)" }
            for id in options {
                option { key: "{id}", value: "{id}", selected: execution() == Some(id), "Execution {id}" }
            }
        }
    }
}

fn diagram_available(report: &Value) -> bool {
    report.get("history_error").is_none() && matches!(report.get("outcomes"), Some(Value::Array(_)))
}

fn report_contents(report: &Rc<Value>, revision: u64) -> Element {
    rsx! {
        dl { class: "workflow-run-meta",
            dt { "Current run status" }
            dd { "{field(report, \"status\")}" }
            dt { "Total cost (micro-USD)" }
            dd { "{field(report, \"cost_microusd\")}" }
            dt { "Execution cost (micro-USD)" }
            dd { "{field(report, \"execution_cost_microusd\")}" }
            dt { "Selected execution" }
            dd { "{field(report, \"execution\")}" }
            dt { "Current execution" }
            dd { "{field(report, \"current_execution\")}" }
            if matches!(report.get("status").and_then(Value::as_str), Some("running" | "waiting-budget")) {
                if let Some(paused) = report.get("paused").and_then(Value::as_bool) {
                    dt { "Dispatch" }
                    dd { if paused { "Paused" } else { "Enabled" } }
                }
            }
        }
        if report.get("execution") != report.get("current_execution") {
            p { "Viewing a historical execution. Current run status and total cost describe the run now, not this attempt." }
        }
        if let Some(error) = report.get("history_error") {
            p { role: "alert", "History unavailable: {error}. Status and cost may still be available." }
        }
        if let Some(error) = report.get("result_error") {
            p { role: "alert", "Result unavailable: {error}. Run history may still be available." }
        }
        for (key, title) in [("result", "Result"), ("active", "Active steps"), ("never_ran", "Steps never run"), ("executions", "Executions")] {
            if let Some(value) = report.get(key) {
                section { key: "{key}", h3 { "{title}" } pre { "{value:#}" } }
            }
        }
        for (key, title) in [("timeline", "Timeline"), ("outcomes", "Outcomes")] {
            section { key: "{key}", h3 { "{title}" }
                match report.get(key) {
                    Some(Value::Array(entries)) if entries.is_empty() => rsx! { p { "No entries recorded." } },
                    Some(Value::Array(_)) if key == "timeline" => rsx! {
                        timeline::Timeline {
                            key: "{field(report, \"execution\")}-{revision}",
                            report: Rc::clone(report),
                        }
                    },
                    Some(value) => rsx! { pre { "{value:#}" } },
                    None => rsx! { p { "Not available." } },
                }
            }
        }
    }
}

fn field(report: &Value, key: &str) -> String {
    match report.get(key) {
        Some(Value::String(value)) => value.to_owned(),
        Some(Value::Number(value)) => value.to_string(),
        _ => "Not recorded".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_surfaces_and_text_follow_theme_roles() {
        assert!(
            NATIVE_STYLES
                .contains(".native-inspector { background: var(--panel); color: var(--text);")
        );
        assert!(!NATIVE_STYLES.contains("background: #fff;"));
        assert!(!NATIVE_STYLES.contains("color: #172033;"));
        assert!(NATIVE_STYLES.contains("[role='alert'] { color: var(--error); }"));
        assert!(NATIVE_STYLES.contains("background: var(--soft);"));
    }

    #[test]
    fn native_target_builds_scoped_path_and_normalizes_uuid() -> Result<(), TargetError> {
        let target = RunTarget::parse(
            "FEDCBA98-7654-3210-FEDC-BA9876543210",
            "01234567-89AB-CDEF-0123-456789ABCDEF",
        )?;
        assert_eq!(
            target.path(),
            "/api/flow/fedcba98-7654-3210-fedc-ba9876543210/runs/01234567-89ab-cdef-0123-456789abcdef"
        );
        Ok(())
    }

    #[test]
    fn native_target_rejects_invalid_identifiers() {
        let run = "01234567-89ab-cdef-0123-456789abcdef";
        for project in [
            "",
            "  ",
            ".",
            "..",
            "project\nname",
            "team/project",
            "project%2F",
            "project?",
            "project#",
            "é",
        ] {
            assert!(RunTarget::parse(project, run).is_err());
        }
        assert!(RunTarget::parse(&"a".repeat(129), run).is_err());
        assert!(RunTarget::parse("standalone-label", run).is_err());
        for invalid_run in ["", "../diagram", "01234567-89ab-cdef-0123-456789abcdeg"] {
            assert!(RunTarget::parse(run, invalid_run).is_err());
        }
    }

    #[test]
    fn degraded_history_hides_diagram_but_preserves_summary() {
        let degraded = serde_json::json!({"status": "failed", "cost_microusd": 42, "history_error": "invalid_history", "outcomes": []});
        assert!(!diagram_available(&degraded));
        assert_eq!(field(&degraded, "status"), "failed");
        assert_eq!(field(&degraded, "cost_microusd"), "42");
        assert!(!diagram_available(
            &serde_json::json!({"status": "running"})
        ));
        assert!(!diagram_available(&serde_json::json!({"outcomes": {}})));
        assert!(diagram_available(&serde_json::json!({"outcomes": []})));
    }
}
