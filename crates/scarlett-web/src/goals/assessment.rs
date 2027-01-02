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
    let key_result_id = result.id.clone();
    let mut submit = move |judgment: Judgment| {
        if saving() {
            return;
        }
        saving.set(true);
        failure.set(None);
        let project = project_id.clone();
        let input = RecordAssessment {
            objective_id: objective_id.clone(),
            key_result_id: key_result_id.clone(),
            judgment,
        };
        spawn(async move {
            let url = format!("{}/{}/goals/assessments", api::PROJECTS, api::encode(&project));
            let response = api::post_project::<Assessment>(&url, &project, &input).await;
            saving.set(false);
            match response {
                Ok(_) => refresh.call(()),
                Err(error) => failure.set(Some(error.to_string())),
            }
        });
    };
    let mut meets = submit.clone();
    rsx! {
        h4 { "Owner judgment: {result.id}" }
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
