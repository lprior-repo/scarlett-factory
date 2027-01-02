use dioxus::prelude::*;

use super::client::Api;
use super::common::{Loading, RunLoadError, legacy_run_path};
use super::model::{Run, cost};

#[component]
pub fn RunReportScreen(project: String, run_id: String) -> Element {
    let api = Api::http();
    let request_project = project.clone();
    let request_run = run_id.clone();
    let mut revision = use_signal(|| 0u64);
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(request_project, request_run, refresh)| {
        let api = api.clone();
        async move {
            let _ = refresh;
            api.run(&request_project, &request_run).await
        }
    }));
    let loaded = resource.read();
    match &*loaded {
        None => rsx! { Loading { label: "Loading report…" } },
        Some(Err(error)) => rsx! { RunLoadError { project, run_id, error: error.clone(), on_retry: move |_| revision += 1 } },
        Some(Ok(run)) => rsx! { ReportView { project, run: run.clone() } },
    }
}

#[component]
fn ReportView(project: String, run: Run) -> Element {
    let approval = run.lifecycle.approval.as_ref().map(|approval| approval.state.as_str()).filter(|state| !state.is_empty()).unwrap_or("Not recorded");
    let outcome = if run.status().is_empty() { "Not recorded" } else { run.status() };
    let amount = cost(&run.usage);
    let events = legacy_run_path(&project, &run.id, "/events");
    let artifacts = legacy_run_path(&project, &run.id, "/artifacts");
    let overview = legacy_run_path(&project, &run.id, "");
    rsx! {
        main { class: "runs-report",
            a { href: "{overview}", "Run overview" }
            h1 { "Report: {run.title}" }
            dl {
                div { dt { "Outcome" } dd { "{outcome}" } }
                div { dt { "Cost" } dd { "{amount}" } }
                div { dt { "Approval" } dd { "{approval}" } }
            }
            if let Some(reason) = &run.lifecycle.status.reason { p { "{reason}" } }
            nav { aria_label: "Run evidence",
                a { href: "{events}", "Events" }
                a { href: "{artifacts}", "Artifacts" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_shows_stored_run_values_and_evidence_links() {
        let run: Run = serde_json::from_value(serde_json::json!({
            "id":"run-7", "title":"Release", "lifecycle": {
                "status":{"kind":"failed", "reason":"Checks failed"},
                "approval":{"state":"denied"}
            }, "usage":{"cost":{"usd_micros":1250000}}
        })).unwrap();
        let mut dom = VirtualDom::new_with_props(ReportView, ReportViewProps { project: "project-1".into(), run });
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        for expected in ["Release", "failed", "Checks failed", "denied", "1.25", "/runs/run-7/events", "/runs/run-7/artifacts"] {
            assert!(html.contains(expected), "missing {expected} in {html}");
        }
    }
}
