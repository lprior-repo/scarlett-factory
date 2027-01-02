use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use crate::api;

#[derive(Deserialize)]
struct Report {
    evidence: Vec<Value>,
}

fn label(value: &Value) -> String {
    match value {
        Value::Null => "not recorded".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn observations(change: &Value, number: &str) -> Element {
    let plan = change["plan"]["clauses"].as_array().and_then(|rows| {
        rows.iter().find(|row| row["number"].as_u64().map(|n| n.to_string()).as_deref() == Some(number))
    });
    let tests = change["results"].as_array().and_then(|rows| {
        rows.iter().find_map(|matrix| matrix["clauses"][number].as_array())
    });
    rsx! {
        if let Some(item) = plan {
            p { "Model or reviewed gap: " {label(&item["model"])} }
            p { "Assumptions: " {label(&item["assumptions"])} " · Bounds: " {label(&item["bounds"])} }
            p { "Expected Rust: " code { {label(&item["rust"])} } " · Check: " {label(&item["check"])} }
            p { "Example: " {label(&item["example"])} " · Counterexample: " {label(&item["counterexample"])} }
        } else { p { "Model mapping not recorded." } }
        if let Some(tests) = tests.filter(|rows| !rows.is_empty()) {
            ul { for test in tests {
                li { code { {label(&test["functions"])} } " → " {label(&test["kind"])} " test " code { {label(&test["test"])} } " passed" }
            } }
        } else { p { "No signed test observations for this clause." } }
    }
}

fn change_details(change: &Value) -> Element {
    let metrics = &change["metrics"];
    rsx! {
        details {
            summary { {label(&change["package"])} " · " {label(&change["revision"])} }
            p { "Intent: " {label(&change["intent"])} " · Contract version: " {label(&change["version"])} }
            p { "Run: " {label(&change["run"])} " · Generation: " {label(&change["generation"])} }
            p { "Tree: " code { {label(&change["tree"])} } }
            p { "Verified base: " code { {label(&change["base"])} } " · Publication parent: " code { {label(&change["parent"])} } }
            p { "Artifact: " code { {label(&change["artifact"])} } }
            p { "Policy: " {label(&change["policy"])} " · Independent verifier: " {label(&change["reviewer"])} }
            pre { {label(&change["toolchain"])} }
            p { "Rejected attempts before seal: " {label(&metrics["repairs"])} " · Failures after an earlier check passed: " {label(&metrics["lateFailures"])} " · Last rejected checks (ms): " {label(&metrics["lastRejectionMs"])} }
            if let Some(clauses) = change["requirements"].as_array() {
                for clause in clauses {
                    h4 { "Clause " {label(&clause["number"])} ": " {label(&clause["requirement"])} }
                    {observations(change, &label(&clause["number"]))}
                }
            } else { p { "No locked clauses recorded." } }
            h4 { "Recorded checks" }
            if let Some(steps) = change["steps"].as_array() {
                ol { for step in steps { li { {label(&step["step"])} ": " {label(&step["status"])} " · " {label(&step["counts"])} " · " {label(&step["durationMs"])} " ms" } } }
            } else { p { "No matching gate run. Do not infer a pass." } }
            h4 { "Reviews of this exact revision" }
            if let Some(reviews) = change["reviews"].as_array().filter(|rows| !rows.is_empty()) {
                for review in reviews {
                    p { if review["self_review"] == true { "Self-review (not certification): " } else { "Reviewer: " } {label(&review["verdict"])} " · " {label(&review["findings"])} }
                    p { {label(&review["rubric"])} " · " {label(&review["acceptance_tests"])} }
                }
            } else { p { "No matching review recorded." } }
            if let Some(rows) = change["rejections"].as_array().filter(|rows| !rows.is_empty()) {
                h4 { "Prior rejections" }
                ul { for row in rows { li { {label(&row["tree"])} " · " {label(&row["code"])} if let Some(clause) = row["clause"].as_str() { " · {clause}" } } } }
            }
        }
    }
}

#[component]
pub(super) fn ChangeEvidence(project_id: String) -> Element {
    let mut report = use_resource(move || {
        let project = project_id.clone();
        async move { api::get_project::<Report>("/web/verification/evidence", &project).await }
    });
    rsx! {
        h2 { "Change evidence" }
        p { "Latest 20 sealed changes. Bounded observations are not proof of the deployed binary. Metrics cover up to 128 attempts per task." }
        button { r#type: "button", onclick: move |_| report.restart(), "Refresh change evidence" }
        match &*report.read() {
            None => rsx! { p { role: "status", "Loading change evidence…" } },
            Some(Err(error)) => rsx! { p { role: "alert", "Cannot load evidence: {error}" } },
            Some(Ok(data)) if data.evidence.is_empty() => rsx! { p { "No sealed changes yet." } },
            Some(Ok(data)) => rsx! { for change in &data.evidence { {change_details(change)} } },
        }
    }
}
