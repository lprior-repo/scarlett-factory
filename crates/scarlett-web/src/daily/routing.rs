use dioxus::prelude::*;
use scarlett_core::daily::reviews::{RoutingProposal, TierRoutingReview};

use super::Unit;
use crate::goals::percent;

pub(super) fn review(tiers: &[TierRoutingReview], proposals: &[RoutingProposal]) -> Element {
    rsx! {
        h3 { "Weekly routing" }
        table { aria_label: "Routing outcomes by starting tier",
            thead { tr { th { "Starting tier" } th { "Runs" } th { "Escalation" } th { "Cost per accepted outcome" } } }
            tbody {
                for tier in tiers {
                    tr { key: "{tier.starting_tier}",
                        th { scope: "row", "{tier.starting_tier}" }
                        td { "{tier.runs}" }
                        td { "{percent(tier.escalation_percent)} ({tier.escalated} runs)" }
                        td {
                            if let Some(cost) = tier.cost_per_outcome_usd { "{Unit::Dollars.show(cost)} ({tier.outcome_points} outcomes)" }
                            else { "Not measured" }
                        }
                    }
                }
            }
        }
        if !proposals.is_empty() {
            h4 { "Proposed routing changes" }
            ul { for proposal in proposals { li { "{proposal.role}: {proposal.from_model} to {proposal.to_model} - {proposal.reason}" } } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(_: ()) -> Element {
        let tiers = vec![TierRoutingReview { starting_tier: "cheap".into(), runs: 4, escalated: 1, escalation_percent: 25.0, outcome_points: 2, cost_per_outcome_usd: Some(1.25) }];
        let proposals = vec![RoutingProposal { role: "review".into(), from_model: "first".into(), to_model: "second".into(), reason: "quality".into() }];
        rsx! { {review(&tiers, &proposals)} }
    }
    #[test]
    fn routing_screen_displays_comparable_evidence_and_proposal() {
        let mut dom = VirtualDom::new_with_props(fixture, ());
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("cheap"));
        assert!(html.contains("25% (1 runs)"));
        assert!(html.contains("$1.25 (2 outcomes)"));
        assert!(html.contains("review: first to second - quality"));
    }
}
