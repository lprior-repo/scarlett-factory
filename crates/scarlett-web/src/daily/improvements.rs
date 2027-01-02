use dioxus::prelude::*;
use scarlett_core::daily::reviews::{ImprovementDecision, RecordImprovementDecision, WeeklyImprovement};
use serde::Deserialize;

use crate::{api, goals::{metric_label, percent}, shell::ErrorNotice};

#[derive(Deserialize)]
struct SavedDecision {
    decision: ImprovementDecision,
}

#[component]
pub(super) fn Improvement(review: WeeklyImprovement, project_id: String, refresh: EventHandler<()>, editable: bool) -> Element {
    let mut saving = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let objective_id = review.objective_id.clone();
    let mut submit = move |decision| {
        if saving() { return; }
        saving.set(true);
        failure.set(None);
        let project = project_id.clone();
        let input = RecordImprovementDecision { objective_id: objective_id.clone(), decision };
        spawn(async move {
            let url = format!("{}/{}/goals/improvement-decisions", api::PROJECTS, api::encode(&project));
            let response = api::post_project::<SavedDecision>(&url, &project, &input).await;
            saving.set(false);
            match response {
                Ok(saved) if saved.decision == decision => refresh.call(()),
                Ok(_) => failure.set(Some("The saved decision did not match".to_owned())),
                Err(error) => failure.set(Some(error.to_string())),
            }
        });
    };
    let mut keep = submit.clone();
    let mut change = submit.clone();
    let result = review.result_percent.map_or_else(|| "Not measured".to_owned(), percent);
    let target = review.target_percent.map_or_else(|| "Not set".to_owned(), percent);
    let counterweight = review.counterweight_percent.map_or_else(|| "Not measured".to_owned(), percent);
    let decision = match review.decision {
        Some(ImprovementDecision::Keep) => "Keep",
        Some(ImprovementDecision::Change) => "Change",
        Some(ImprovementDecision::RollBack) => "Roll back",
        None => "No decision",
    };
    rsx! {
        article {
            h4 { "{review.title}" }
            p { "{metric_label(review.target_metric)}: {result}; target {target}" }
            p { "Counterweight {metric_label(review.counterweight)}: {counterweight}; floor {percent(review.counterweight_floor_percent)}" }
            p { "Decision: {decision}" }
            if let Some(trial) = &review.trial {
                p { "Before: " {trial.baseline_percent.map_or_else(|| "Not measured".to_owned(), percent)} " · After: " {trial.trial_percent.map_or_else(|| "Not measured".to_owned(), percent)} }
                p { match trial.improved { Some(true) => "Improved", Some(false) => "Not improved", None => "Insufficient measurements" } }
            }
            if let Some(error) = failure() { ErrorNotice { message: format!("Could not save decision: {error}") } }
            if editable {
                button { r#type: "button", disabled: saving(), onclick: move |_| keep(ImprovementDecision::Keep), "Keep" }
                button { r#type: "button", disabled: saving(), onclick: move |_| change(ImprovementDecision::Change), "Change" }
                button { r#type: "button", disabled: saving(), onclick: move |_| submit(ImprovementDecision::RollBack), "Roll back" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_core::goals::Metric;

    fn fixture(_: ()) -> Element {
        let review = WeeklyImprovement {
            objective_id: "delivery".into(), title: "Improve delivery".into(),
            target_metric: Metric::RunSuccess, target_percent: Some(90.0), result_percent: Some(75.0),
            counterweight: Metric::CardsPublishedUnaided, counterweight_percent: Some(60.0),
            counterweight_floor_percent: 50.0, decision: Some(ImprovementDecision::Change), trial: None,
        };
        rsx! { Improvement { review, project_id: "project", refresh: move |_| {}, editable: true } }
    }

    #[test]
    fn improvement_screen_shows_metrics_and_decision_controls() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Improve delivery"));
        assert!(html.contains("75%; target 90%"));
        assert!(html.contains("60%; floor 50%"));
        assert!(html.contains("Decision: Change"));
        assert!(html.contains(">Keep</button>"));
        assert!(html.contains(">Roll back</button>"));
    }
}
