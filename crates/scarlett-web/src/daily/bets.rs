use dioxus::prelude::*;
use scarlett_core::daily::reviews::{BetVerdict, GoalBetScorecard, RecordBetVerdict};
use serde::Deserialize;

use crate::{api, goals::percent, shell::ErrorNotice};

#[derive(Deserialize)]
struct SavedVerdict { verdict: BetVerdict }

#[component]
pub(super) fn Scorecard(scorecard: GoalBetScorecard, project_id: String, refresh: EventHandler<()>, editable: bool) -> Element {
    let mut work_item = use_signal(String::new);
    let mut saving = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let objective_id = scorecard.objective_id.clone();
    let mut submit = move |verdict| {
        if saving() || work_item().trim().is_empty() { return; }
        saving.set(true);
        failure.set(None);
        let project = project_id.clone();
        let input = RecordBetVerdict { objective_id: objective_id.clone(), work_item_id: work_item().trim().to_owned(), verdict };
        spawn(async move {
            let url = format!("{}/{}/goals/bet-verdicts", api::PROJECTS, api::encode(&project));
            let response = api::post_project::<SavedVerdict>(&url, &project, &input).await;
            saving.set(false);
            match response {
                Ok(saved) if saved.verdict == verdict => refresh.call(()),
                Ok(_) => failure.set(Some("The saved verdict did not match".to_owned())),
                Err(error) => failure.set(Some(error.to_string())),
            }
        });
    };
    let mut confirmed = submit.clone();
    let mut partial = submit.clone();
    let mut refuted = submit.clone();
    let confirmed_share = scorecard.confirmed_percent.map_or_else(|| "Not measured".to_owned(), percent);
    let refuted_share = scorecard.refuted_percent.map_or_else(|| "Not measured".to_owned(), percent);
    rsx! {
        article {
            h4 { "{scorecard.title}" }
            p { "Confirmed: {scorecard.confirmed} ({confirmed_share}); partial: {scorecard.partial}; refuted: {scorecard.refuted} ({refuted_share}); inconclusive: {scorecard.inconclusive}" }
            if scorecard.rethink_strategy { p { "Repeated refutes: rethink this goal's strategy." } }
            if let Some(error) = failure() { ErrorNotice { message: format!("Could not save verdict: {error}") } }
            if editable {
                label { "Work item ID" input { value: "{work_item}", oninput: move |event| work_item.set(event.value()) } }
                button { r#type: "button", disabled: saving(), onclick: move |_| confirmed(BetVerdict::Confirmed), "Confirm" }
                button { r#type: "button", disabled: saving(), onclick: move |_| partial(BetVerdict::Partial), "Partial" }
                button { r#type: "button", disabled: saving(), onclick: move |_| refuted(BetVerdict::Refuted), "Refute" }
                button { r#type: "button", disabled: saving(), onclick: move |_| submit(BetVerdict::Inconclusive), "Inconclusive" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(_: ()) -> Element {
        let scorecard = GoalBetScorecard { objective_id: "delivery".into(), title: "Reliable delivery".into(), confirmed: 1, refuted: 2, partial: 1, inconclusive: 1, confirmed_percent: Some(100.0 / 3.0), refuted_percent: Some(200.0 / 3.0), rethink_strategy: true };
        rsx! { Scorecard { scorecard, project_id: "project", refresh: move |_| {}, editable: true } }
    }

    #[test]
    fn scorecard_displays_shares_and_rethinking_signal() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Confirmed: 1 (33.3%); partial: 1; refuted: 2 (66.6%); inconclusive: 1"));
        assert!(html.contains("Repeated refutes: rethink this goal"));
        assert!(html.contains("Work item ID"));
    }
}
