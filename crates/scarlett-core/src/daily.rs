pub use chrono::NaiveDate;
use chrono::{DateTime, Days, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod anti_patterns;
pub mod cadence;
pub mod merge_flow;
pub mod reviews;

pub const SAMPLES: usize = 20;
const LIMIT_FACTOR: f64 = 2.66;
const REPORT_TIME: NaiveTime = match NaiveTime::from_hms_opt(8, 0, 0) {
    Some(time) => time,
    None => NaiveTime::MIN,
};
pub fn due<Z: TimeZone>(date: NaiveDate, zone: &Z) -> DateTime<Utc> {
    let local = date.and_time(REPORT_TIME);
    zone.from_local_datetime(&local)
        .earliest()
        .map_or_else(|| local.and_utc(), |time| time.with_timezone(&Utc))
}
pub fn latest<Z: TimeZone>(now: DateTime<Utc>, zone: &Z) -> NaiveDate {
    let today = now.with_timezone(zone).date_naive();
    if due(today, zone) <= now {
        today
    } else {
        before(today, 1)
    }
}
pub fn before(date: NaiveDate, days: u64) -> NaiveDate {
    match date.checked_sub_days(Days::new(days)) {
        Some(date) => date,
        None => NaiveDate::MIN,
    }
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Signal {
    NoValue,
    Learning { days: usize },
    Normal { low: f64, high: f64 },
    Unusual { low: f64, high: f64 },
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Measure {
    pub value: Option<f64>,
    pub previous: Option<f64>,
    pub signal: Signal,
}
impl Measure {
    pub fn of(days: &[Option<f64>]) -> Self {
        let (value, earlier) = days
            .split_last()
            .map_or((None, days), |(last, earlier)| (*last, earlier));
        Self {
            value,
            previous: earlier.last().copied().flatten(),
            signal: value.map_or(Signal::NoValue, |value| signal(value, earlier)),
        }
    }

    /// Keep the observed total for display, but compare only fully recorded days.
    /// Partial days cannot contribute to a day-before change or the historical range.
    pub fn of_recorded(days: impl ExactSizeIterator<Item = (Option<f64>, bool)>) -> Self {
        let mut comparable = Vec::with_capacity(days.len());
        let mut observed = None;
        for (value, complete) in days {
            observed = value;
            comparable.push(if complete { value } else { None });
        }
        let mut measure = Self::of(&comparable);
        if measure.value.is_none() {
            measure.previous = None;
        }
        measure.value = observed;
        measure
    }
}
fn len_as_f64(len: usize) -> f64 {
    match u32::try_from(len) {
        Ok(len) => f64::from(len),
        Err(_) => 0.0,
    }
}

fn signal(value: f64, earlier: &[Option<f64>]) -> Signal {
    let mut samples: Vec<f64> = earlier
        .iter()
        .rev()
        .filter_map(|day| *day)
        .take(SAMPLES)
        .collect();
    if samples.len() < SAMPLES {
        return Signal::Learning {
            days: samples.len(),
        };
    }
    samples.reverse();
    let mean = samples.iter().sum::<f64>() / len_as_f64(samples.len());
    let moves = samples.windows(2).filter_map(|pair| match pair {
        [a, b] => Some((b - a).abs()),
        _ => None,
    });
    let reach = LIMIT_FACTOR * moves.sum::<f64>() / len_as_f64(samples.len().saturating_sub(1));
    let (low, high) = ((mean - reach).max(0.0), mean + reach);
    if value < low || value > high {
        Signal::Unusual { low, high }
    } else {
        Signal::Normal { low, high }
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyGoal {
    pub id: String,
    pub title: String,
    pub key_results: Vec<DailyKeyResult>,
    pub flow: GoalFlow,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalFlow {
    pub merged: Measure,
    pub features: Measure,
    pub defects: Measure,
    pub risks: Measure,
    pub debt: Measure,
    pub improvements: Measure,
    pub median_ms: Measure,
    #[serde(default)]
    pub consistently_fast: bool,
    pub spend_usd: Measure,
    pub completed_runs: Measure,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyKeyResult {
    pub id: String,
    #[serde(default)]
    pub project_wide: bool,
    pub target_percent: Option<f64>,
    pub current_percent: Option<f64>,
    pub previous_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment: Option<crate::goals::Assessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_assessment: Option<crate::goals::Assessment>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Station {
    pub phase: String,
    pub cards: u32,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyBoard {
    pub board: String,
    pub completed: Measure,
    pub completed_by_kind: BTreeMap<String, u32>,
    pub flow_time_p50_ms: Measure,
    #[serde(default)]
    pub flow_time_consistently_fast: bool,
    pub efficiency_percent: Measure,
    pub load: Vec<Station>,
    pub biggest_wait: Option<String>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearMissReview {
    pub clause: String,
    pub count: u64,
    pub implementation_fix_required: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyReport {
    pub date: NaiveDate,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub earlier: Option<NaiveDate>,
    pub later: Option<NaiveDate>,
    pub goals: Vec<DailyGoal>,
    #[serde(default)]
    pub decisions: DailyDecisions,
    #[serde(default)]
    pub planning_budgets: Vec<DailyPlanningBudget>,
    #[serde(default)]
    pub work_mixes: Vec<DailyWorkMix>,
    #[serde(default)]
    pub lane_defect_alerts: Vec<LaneDefectAlert>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_vs_actual: Option<DailyPlan>,
    #[serde(default)]
    pub weekly_near_misses: Vec<NearMissReview>,
    #[serde(default)]
    pub debt_capacity: Vec<DebtCapacityReview>,
    pub published: Measure,
    pub runs_started: Measure,
    pub run_success_percent: Measure,
    pub runs_ended: u32,
    pub tokens: Measure,
    pub runs_with_tokens: u32,
    pub cost_usd: Measure,
    pub runs_with_cost: u32,
    #[serde(default)]
    pub card_costs: Vec<CardCost>,
    pub failures: Vec<Failure>,
    #[serde(default)]
    pub station_failures: Vec<StationFailure>,
    #[serde(default)]
    pub quality: crate::controller_action::QualityReport,
    pub boards: Vec<DailyBoard>,
    #[serde(default)]
    pub merge_flow: merge_flow::MergeFlow,
    pub flow_quality: FlowQuality,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_health: Option<MainHealth>,
    #[serde(default)]
    pub budget_signals: Vec<BudgetSignal>,
    #[serde(default)]
    pub weeks: Vec<Week>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_constraint: Option<reviews::ConstraintReview>,
    #[serde(default)]
    pub weekly_feedback: Vec<reviews::WeeklyFeedback>,
    #[serde(default)]
    pub weekly_goal_comparison: Vec<DailyGoal>,
    #[serde(default)]
    pub quarterly_goal_comparison: Vec<DailyGoal>,
    #[serde(default)]
    pub weekly_improvements: Vec<reviews::WeeklyImprovement>,
    #[serde(default)]
    pub weekly_bet_scorecards: Vec<reviews::GoalBetScorecard>,
    #[serde(default)]
    pub bets: BetActivity,
    #[serde(default)]
    pub weekly_routing: Vec<reviews::TierRoutingReview>,
    #[serde(default)]
    pub routing_proposals: Vec<reviews::RoutingProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_goals: Option<reviews::MonthlyGoals>,
    #[serde(default)]
    pub monthly_distributions: Vec<reviews::MonthlyDistribution>,
    #[serde(default)]
    pub monthly_capacity: Vec<reviews::MonthlyCapacity>,
    #[serde(default)]
    pub monthly_budgets: Vec<reviews::MonthlyBudget>,
    #[serde(default)]
    pub monthly_outcome_costs: Vec<reviews::MonthlyOutcomeCost>,
    #[serde(default)]
    pub review_replay: ReviewReplay,
    #[serde(default)]
    pub cadence_reviews: Vec<cadence::CadenceReview>,
    #[serde(default)]
    pub anti_patterns: Vec<cadence::AntiPatternSignal>,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BetActivity {
    pub confirmed: i64,
    pub partial: i64,
    pub refuted: i64,
    pub inconclusive: i64,
    #[serde(default)]
    pub returned: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetSignal {
    pub id: String,
    pub goal: Option<String>,
    pub tier: String,
    pub unit: String,
    pub period: String,
    pub limit: i64,
    pub spent: Option<i64>,
    #[serde(default)]
    pub change: Option<i64>,
    pub reserved: i64,
    pub state: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MainHealth {
    pub red_since: Option<DateTime<Utc>>,
    pub paused_lanes: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowQuality {
    pub first_pass: Measure,
    pub escalation: Measure,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyDecisions {
    pub pending_budgets: Vec<PendingBudgetDecision>,
    pub aged_items: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingBudgetDecision {
    pub id: String,
    pub goal_id: Option<String>,
    pub tier: String,
    pub unit: String,
    pub increase: i64,
    pub blocked_items: i64,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPlanningBudget {
    pub objective_id: String,
    pub title: String,
    pub budget: crate::goals::PlanningBudget,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyWorkMix {
    pub objective_id: String,
    pub title: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub targets: crate::goals::PlanningTargets,
    pub counts: BTreeMap<String, i64>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPlan {
    pub planned: Measure,
    pub unplanned: Measure,
    pub canceled: Measure,
    pub aged: Measure,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneDefectAlert {
    pub lane: String,
    pub recent_features: i64,
    pub previous_features: i64,
    pub defects: i64,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtCapacityReview {
    pub objective_id: String,
    pub title: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub debt_cycles: [i64; 2],
    pub earlier_features: i64,
    pub later_features: i64,
    pub capacity_increased: Option<bool>,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardCost {
    pub work_item_id: String,
    pub recorded_usd: Option<f64>,
    pub unpriced_runs: i64,
    pub lifetime_usd: Option<f64>,
    #[serde(default)]
    pub lifetime_unpriced_runs: i64,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReplay {
    pub cards: i64,
    pub priced: i64,
    pub cost_usd: Option<f64>,
    pub returned: i64,
}
impl ReviewReplay {
    pub const MIN_CARDS: i64 = 5;
    pub fn keep_review(&self) -> bool {
        self.cards >= Self::MIN_CARDS && self.returned > 0
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Week {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub partial: bool,
    pub waits: Vec<crate::flow::weekly::Wait>,
    pub excluded_cards: usize,
    pub failures: Vec<Failure>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationFailure {
    pub station: String,
    pub class: String,
    pub runs: i64,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Failure {
    pub class: Option<String>,
    pub runs: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub example_run_ids: Vec<String>,
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap_or_default()
    }
    #[test]
    fn a_report_is_due_at_eight_local_and_not_a_moment_earlier() {
        let Some(zone) = FixedOffset::west_opt(6 * 3600) else {
            unreachable!("six hours is a valid offset")
        };
        let day = |text: &str| latest(at(text), &zone).to_string();
        assert_eq!(day("2026-12-23T13:59:59Z"), "2026-12-22");
        assert_eq!(day("2026-12-23T14:00:00Z"), "2026-12-23");
        assert_eq!(day("2026-12-24T05:00:00Z"), "2026-12-23");
    }
    #[test]
    fn nineteen_days_are_not_enough_to_call_a_value_unusual() {
        let mut days = vec![Some(10.0); 19];
        days.push(Some(500.0));
        assert_eq!(Measure::of(&days).signal, Signal::Learning { days: 19 });
        days.insert(0, Some(10.0));
        assert!(matches!(Measure::of(&days).signal, Signal::Unusual { .. }));
    }
    #[test]
    fn limits_follow_the_day_to_day_change_and_skip_days_without_a_value() {
        let mut days: Vec<Option<f64>> = (0..20)
            .flat_map(|n| [None, Some(if n % 2 == 0 { 10.0 } else { 12.0 })])
            .collect();
        days.push(Some(16.3));
        let normal = Measure::of(&days);
        assert!(matches!(normal.signal, Signal::Normal { low, high }
                if (low - 5.68).abs() < 1e-9 && (high - 16.32).abs() < 1e-9));
        assert_eq!(normal.previous, Some(12.0));
        for value in [16.4, 5.6] {
            days.pop();
            days.push(Some(value));
            assert!(matches!(Measure::of(&days).signal, Signal::Unusual { .. }));
        }
    }
    #[test]
    fn recorded_daily_totals_keep_partial_values_but_do_not_compare_them() {
        let partial_today =
            Measure::of_recorded([(Some(8.0), true), (Some(4.0), false)].into_iter());
        assert_eq!(partial_today.value, Some(4.0));
        assert_eq!(partial_today.previous, None);
        assert_eq!(partial_today.signal, Signal::NoValue);

        let partial_yesterday =
            Measure::of_recorded([(Some(4.0), false), (Some(8.0), true)].into_iter());
        assert_eq!(partial_yesterday.value, Some(8.0));
        assert_eq!(partial_yesterday.previous, None);
        assert_eq!(partial_yesterday.signal, Signal::Learning { days: 0 });

        let complete = Measure::of_recorded([(Some(8.0), true), (Some(0.0), true)].into_iter());
        assert_eq!(complete.value, Some(0.0));
        assert_eq!(complete.previous, Some(8.0));
        let partial_zero =
            Measure::of_recorded([(Some(8.0), true), (Some(0.0), false)].into_iter());
        assert_eq!(partial_zero.value, Some(0.0));
        assert_eq!(partial_zero.previous, None);
        assert_eq!(partial_zero.signal, Signal::NoValue);

        let absent = Measure::of_recorded([(Some(8.0), true), (None, true)].into_iter());
        assert_eq!(absent.value, None);
        assert_eq!(absent.previous, None);
    }
    #[test]
    fn recorded_daily_totals_exclude_partial_history_from_the_range() {
        let mut days = vec![(Some(10.0), true); SAMPLES - 1];
        days.push((Some(500.0), false));
        days.push((Some(10.0), true));
        let learning = Measure::of_recorded(days.iter().copied());
        assert_eq!(learning.previous, None);
        assert_eq!(learning.signal, Signal::Learning { days: SAMPLES - 1 });

        days.insert(0, (Some(10.0), true));
        let normal = Measure::of_recorded(days.iter().copied());
        assert_eq!(normal.previous, None);
        assert_eq!(
            normal.signal,
            Signal::Normal {
                low: 10.0,
                high: 10.0
            }
        );

        days.pop();
        days.push((Some(500.0), false));
        let partial = Measure::of_recorded(days.into_iter());
        assert_eq!(partial.value, Some(500.0));
        assert_eq!(partial.previous, None);
        assert_eq!(partial.signal, Signal::NoValue);
    }
    #[test]
    fn a_day_without_a_value_is_not_a_zero() {
        let measure = Measure::of(&[Some(3.0), None]);
        assert_eq!(
            (measure.value, measure.previous, measure.signal),
            (None, Some(3.0), Signal::NoValue)
        );
        assert_eq!(Measure::of(&[]).signal, Signal::NoValue);
    }
}
