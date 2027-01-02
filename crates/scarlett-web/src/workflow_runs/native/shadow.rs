use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::RunTarget;
use crate::api;

#[derive(Deserialize)]
struct Difference {
    record: usize,
    kind: String,
}

#[derive(Deserialize)]
struct Comparison {
    execution: i32,
    records: usize,
    finished: bool,
    matched: bool,
    first_difference: Option<Difference>,
}

fn outcome(result: Comparison, execution: i32) -> Result<String, &'static str> {
    if result.execution != execution || result.records == 0 {
        return Err("No matching execution history was returned.");
    }
    let records = result.records;
    match (result.matched, result.first_difference) {
        (true, None) if result.finished => Ok(format!("Matched all {records} recorded events.")),
        (true, None) => Ok(format!("Matched {records} events so far. This execution is unfinished.")),
        (false, Some(diff)) => Ok(format!("First difference at record {}: {}.", diff.record, diff.kind)),
        _ => Err("The comparison result was inconsistent."),
    }
}

#[component]
pub(super) fn ShadowComparison(target: RunTarget, execution: i32) -> Element {
    let mut source = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut result = use_signal(|| None::<Result<String, &'static str>>);
    rsx! {
        details { id: "native-shadow",
            summary { "Compare a candidate workflow" }
            p { "Replay execution {execution} using recorded inputs. No steps are dispatched or billed." }
            label { r#for: "native-shadow-source", "Candidate YAML" }
            textarea { id: "native-shadow-source", rows: 10, maxlength: 1048576,
                disabled: pending(), value: "{source}", oninput: move |event| {
                    source.set(event.value());
                    result.set(None);
                }
            }
            button { id: "native-shadow-submit", r#type: "button",
                disabled: pending() || source.read().trim().is_empty(), onclick: move |_| {
                    if pending() || source.peek().trim().is_empty() { return; }
                    pending.set(true);
                    result.set(None);
                    let path = format!("{}/compare", target.path());
                    let project = target.project.clone();
                    let body = json!({"execution": execution, "source": &*source.peek()});
                    spawn(async move {
                        let reply = api::post_project::<Comparison>(&path, &project, &body).await;
                        result.set(Some(match reply {
                            Ok(value) => outcome(value, execution),
                            Err(api::ApiError::Http { status: 422, .. }) => Err("Check candidate YAML and run history."),
                            Err(_) => Err("Could not compare this execution. Check project access and refresh the run."),
                        }));
                        pending.set(false);
                    });
                }, "Compare recorded inputs"
            }
            if pending() { p { role: "status", "Comparing recorded events…" } }
            match &*result.read() {
                Some(Ok(message)) => rsx! { p { role: "status", "{message}" } },
                Some(Err(message)) => rsx! { p { role: "alert", "{message}" } },
                None => rsx! {},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_reports_partial_or_stale_history_as_a_full_match() -> Result<(), &'static str> {
        let report = |execution| Comparison {
            execution, records: 7, finished: false, matched: true, first_difference: None,
        };
        assert!(outcome(report(1), 1)?.contains("unfinished"));
        assert!(outcome(report(1), 2).is_err());
        assert!(outcome(Comparison { matched: false, ..report(1) }, 1).is_err());
        Ok(())
    }
}
