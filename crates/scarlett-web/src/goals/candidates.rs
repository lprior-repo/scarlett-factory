use dioxus::prelude::*;
use scarlett_core::goals::CandidatePlan;

use crate::routes::Route;

pub(super) fn selection(plan: &CandidatePlan, project_id: &str) -> Element {
    let selected = plan.candidates.len();
    rsx! {
        h4 { "Recommended work" }
        if let Some(inputs) = &plan.inputs {
            p { "Strategy: {inputs.strategy}" }
            p { "Agent: {inputs.budget.agent_micro_usd} micro USD · Hosting: {inputs.budget.hosting_micro_usd} micro USD · Inference: {inputs.budget.inference_micro_usd} micro USD" }
        }
        p { "{selected} of {plan.capacity} planning slots filled · {plan.reserved_improvement} reserved for improvement" }
        if plan.candidates.is_empty() {
            p { "No eligible work is waiting for this goal." }
        }
        ol {
            for candidate in &plan.candidates {
                li { key: "{candidate.card_id}",
                    Link { to: Route::Card { project_id: project_id.to_owned(), work_item_id: candidate.card_id.clone() },
                        "{candidate.title}"
                    }
                    " · {candidate.plan_type} · {candidate.flow_item}"
                }
            }
        }
    }
}
