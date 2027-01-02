use dioxus::prelude::*;
use scarlett_core::goals::{Assessment, Judgment, KeyResultReport, RecordAssessment};

use crate::{api, shell::ErrorNotice};

#[component]
pub(super) fn OwnerAssessment(
    project_id: String,
    objective_id: String,
    result: KeyResultReport,
    refresh: EventHandler<()>,
) -> Element {
    let mut saving = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let mut pending = use_signal(|| None::<(Judgment, String)>);
    let key_result_id = result.id.clone();
    let mut submit = move |judgment: Judgment| {
        if saving() {
            return;
        }
        let operation = match pending() {
            Some((prior, id)) if prior == judgment => id,
            Some(_) => {
                failure.set(Some("Retry the previous judgment before changing it".into()));
                return;
            }
            None => match web_sys::window().and_then(|window| window.crypto().ok()) {
                Some(crypto) => crypto.random_uuid(),
                None => {
                    failure.set(Some("Could not create an assessment identity".into()));
                    return;
                }
            },
        };
        pending.set(Some((judgment, operation.clone())));
        saving.set(true);
        failure.set(None);
        let project = project_id.clone();
        let input = RecordAssessment {
            objective_id: objective_id.clone(),
            key_result_id: key_result_id.clone(),
            judgment,
            run_id: None,
            operation_id: Some(operation),
        };
        spawn(async move {
            let url = format!("{}/{}/goals/assessments", api::PROJECTS, api::encode(&project));
            let response = api::post_project::<Assessment>(&url, &project, &input).await;
            saving.set(false);
            match response {
                Ok(_) => { pending.set(None); refresh.call(()); },
                Err(error) => failure.set(Some(error.to_string())),
            }
        });
    };
    let mut meets = submit.clone();
    rsx! {
        h4 { "Owner judgment: {result.id}" }
        if let Some(group) = result.outcome_group {
            p { match group {
                scarlett_core::goals::OutcomeGroup::Customer => "Customer outcome",
                scarlett_core::goals::OutcomeGroup::Employee => "Employee outcome",
            } }
        }
        p { class: "muted", "Advisory only. This does not block automated checks." }
        if let Some(value) = &result.assessment {
            p { "{value.judgment.label()} · {value.assessor} · {crate::dates::decision_time(&value.assessed_at.to_rfc3339())}" }
        } else {
            p { "Not yet assessed" }
        }
        if let Some(error) = failure() {
            ErrorNotice { message: format!("Could not save judgment: {error}") }
        }
        button { r#type: "button", disabled: saving(), onclick: move |_| meets(Judgment::MeetsExpectation), "Meets expectation" }
        button { r#type: "button", disabled: saving(), onclick: move |_| submit(Judgment::NeedsWork), "Needs work" }
    }
}
