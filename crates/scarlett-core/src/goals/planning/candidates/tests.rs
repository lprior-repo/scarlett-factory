use super::*;
use scarlett_types::Domain;

fn card(id: String, flow_item: FlowItem, plan_type: PlanType) -> PlanningCandidate {
    PlanningCandidate { title: id.clone(), card_id: id, flow_item, plan_type }
}

fn balanced_supply() -> Vec<PlanningCandidate> {
    [PlanType::Planned, PlanType::Unplanned]
        .into_iter()
        .flat_map(|status| {
            [FlowItem::Feature, FlowItem::Defect, FlowItem::Risk, FlowItem::Debt]
                .into_iter()
                .flat_map(move |kind| (0..20).map(move |n| card(format!("{status}-{kind}-{n}"), kind, status)))
        })
        .collect()
}

#[test]
fn the_same_backlog_yields_different_domain_mixes_and_planned_shares() {
    for (domain, planned, mix) in [
        (Domain::Incubation, 10, [16, 2, 0, 2]),
        (Domain::Transformation, 14, [12, 4, 1, 3]),
        (Domain::Core, 16, [9, 5, 2, 4]),
        (Domain::Platform, 16, [6, 4, 3, 7]),
    ] {
        let plan = select_candidates(PlanningTargets::for_domain(domain), 20, balanced_supply());
        assert_eq!(plan.candidates.iter().filter(|card| card.plan_type == PlanType::Planned).count(), planned);
        assert_eq!([FlowItem::Feature, FlowItem::Defect, FlowItem::Risk, FlowItem::Debt].map(|kind|
            plan.candidates.iter().filter(|card| card.flow_item == kind).count()), mix);
    }
}

#[test]
fn sparse_backlog_uses_available_delivery_work_without_reviving_closed_work() {
    let plan = select_candidates(PlanningTargets::for_domain(Domain::Core), 4, [
        card("old".into(), FlowItem::Feature, PlanType::Aged),
        card("improve".into(), FlowItem::Improvement, PlanType::Planned),
        card("defect-1".into(), FlowItem::Defect, PlanType::Unplanned),
        card("canceled".into(), FlowItem::Feature, PlanType::Canceled),
        card("defect-2".into(), FlowItem::Defect, PlanType::Unplanned),
    ]);
    assert_eq!(plan.candidates.iter().map(|card| card.card_id.as_str()).collect::<Vec<_>>(), ["defect-1", "defect-2"]);
    let zero = select_candidates(PlanningTargets::for_domain(Domain::Core), 0, balanced_supply());
    assert!(zero.candidates.is_empty());
}
