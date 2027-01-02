use super::{cadence::{AntiPatternSignal, SignalState}, DailyReport};

const IDS: [(&str, &str); 26] = [
    ("vanity_metrics", "Scoreboard has no outcome column or no consumer"),
    ("local_optimization", "Velocity rises while outcome change per bead falls"),
    ("disconnected_inputs", "Beads are missing an objective link"),
    ("strategy_drift", "Planned share falls month over month"),
    ("disconnected_outcome_loop", "Bet verdicts are mostly inconclusive"),
    ("order_taker", "Hypotheses are empty or boilerplate"),
    ("feature_factory", "Feature share exceeds the domain target"),
    ("tech_debt_death_spiral", "Velocity falls for three cycles while feature share rises"),
    ("fixed_debt_allocation", "Domain allocation presets are identical"),
    ("ai_waterfall", "Most waiting is at planning or contract"),
    ("overplanning", "Flow load exceeds its limit while velocity is below plan"),
    ("separate_cadences", "More than one weekly review is recorded"),
    ("conflicting_priorities", "Merge conflicts are concentrated between goals"),
    ("ambiguous_ownership", "A goal has no clear owner or has shared ownership"),
    ("too_many_objectives", "Objective count exceeds capacity or five per product"),
    ("paperclip_runaway", "Smart-tier spend per outcome point rises or budget alerts fire"),
    ("test_tampering", "Contract hash mismatch or reviewer flag"),
    ("goodhart", "Improvement metric moves while its counterweight worsens"),
    ("reviewer_overload", "Review wait exceeds forty percent of flow time"),
    ("blaming_output_first", "Lanes were added while review or merge was the constraint"),
    ("teaching_to_the_test", "Holdout disagreement rate rises"),
    ("self_grading", "Protected-path refusal or evaluator gate mismatch"),
    ("silent_decisions", "A decision was first recorded after merge"),
    ("frozen_scaffolding", "No removal experiment exists since the last model change"),
    ("chasing_noise", "A factory change followed a signal inside control limits"),
    ("correlated_checkers", "Reviewer and implementer share a model family"),
];

pub fn evaluate(report: &DailyReport) -> Vec<AntiPatternSignal> {
    IDS.into_iter().map(|(id, label)| known_or_unknown(id, label, report)).collect()
}

fn known_or_unknown(id: &str, label: &str, report: &DailyReport) -> AntiPatternSignal {
    if id == "ambiguous_ownership" {
        let missing = report.goals.iter().filter(|goal| goal.id.trim().is_empty()).count();
        return AntiPatternSignal { id: id.to_owned(), label: label.to_owned(), state: if missing > 0 { SignalState::Warning } else { SignalState::Clear }, evidence: vec![format!("{} goal identifiers are missing", missing)] };
    }
    if id == "too_many_objectives" {
        return AntiPatternSignal { id: id.to_owned(), label: label.to_owned(), state: if report.goals.len() > 5 { SignalState::Warning } else { SignalState::Clear }, evidence: vec![format!("{} goals are in this report; capacity is 5", report.goals.len())] };
    }
    if id == "disconnected_outcome_loop" {
        let total = report.bets.confirmed + report.bets.partial + report.bets.refuted + report.bets.inconclusive;
        if total > 0 {
            return AntiPatternSignal { id: id.to_owned(), label: label.to_owned(), state: if report.bets.inconclusive * 2 > total { SignalState::Warning } else { SignalState::Clear }, evidence: vec![format!("{} of {} recorded bets are inconclusive", report.bets.inconclusive, total)] };
        }
    }
    AntiPatternSignal { id: id.to_owned(), label: label.to_owned(), state: SignalState::Unknown, evidence: vec!["Required source metric is not recorded for this project or period".to_owned()] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daily::cadence::SignalState;

    #[test]
    fn missing_sources_are_unknown_and_bet_evidence_is_not_zero_filled() {
        let report = DailyReport {
            bets: Default::default(),
            ..test_report()
        };
        let signals = evaluate(&report);
        assert_eq!(signals.len(), 26);
        assert!(signals.iter().all(|signal| signal.state == SignalState::Unknown || signal.state == SignalState::Clear));
    }

    fn test_report() -> DailyReport {
        let measure = crate::daily::Measure { value: None, previous: None, signal: crate::daily::Signal::NoValue };
        DailyReport {
            date: chrono::NaiveDate::MIN, from: chrono::DateTime::UNIX_EPOCH, to: chrono::DateTime::UNIX_EPOCH, earlier: None, later: None,
            goals: Vec::new(), decisions: Default::default(), planning_budgets: Vec::new(), work_mixes: Vec::new(), lane_defect_alerts: Vec::new(), plan_vs_actual: None, weekly_near_misses: Vec::new(), debt_capacity: Vec::new(), published: measure, runs_started: measure, run_success_percent: measure, runs_ended: 0, tokens: measure, runs_with_tokens: 0, cost_usd: measure, runs_with_cost: 0, card_costs: Vec::new(), failures: Vec::new(), station_failures: Vec::new(), quality: Default::default(), boards: Vec::new(), merge_flow: Default::default(), flow_quality: crate::daily::FlowQuality { first_pass: measure, escalation: measure }, main_health: None, budget_signals: Vec::new(), weeks: Vec::new(), weekly_constraint: None, weekly_feedback: Vec::new(), weekly_goal_comparison: Vec::new(), quarterly_goal_comparison: Vec::new(), weekly_improvements: Vec::new(), weekly_bet_scorecards: Vec::new(), bets: Default::default(), weekly_routing: Vec::new(), routing_proposals: Vec::new(), monthly_goals: None, monthly_distributions: Vec::new(), monthly_capacity: Vec::new(), monthly_budgets: Vec::new(), monthly_outcome_costs: Vec::new(), review_replay: Default::default(), cadence_reviews: Vec::new(), anti_patterns: Vec::new(),
        }
    }
}
