use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Measure, Week};
use crate::goals::{Assessment, CardPublishes, GoalRuns, Metric};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyFeedback {
    pub objective_id: String,
    pub key_result_id: String,
    pub assessment: Assessment,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementDecision {
    Keep,
    Change,
    RollBack,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyImprovement {
    pub objective_id: String,
    pub title: String,
    pub target_metric: Metric,
    pub target_percent: Option<f64>,
    pub result_percent: Option<f64>,
    pub counterweight: Metric,
    pub counterweight_percent: Option<f64>,
    pub counterweight_floor_percent: f64,
    pub decision: Option<ImprovementDecision>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordImprovementDecision {
    pub objective_id: String,
    pub decision: ImprovementDecision,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConstraintReview {
    pub board: String,
    pub phase: String,
    pub weeks: Vec<StationWeek>,
    pub proposed_fix: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationWeek {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub wait_ms: Option<i64>,
    pub excluded_cards: usize,
}

pub fn constraint(weeks: &[Week]) -> Option<ConstraintReview> {
    let mut completed: Vec<_> = weeks.iter().filter(|week| !week.partial).collect();
    completed.sort_unstable_by_key(|week| std::cmp::Reverse(week.to));
    let current = *completed.first()?;
    let top = current.waits.iter().filter(|wait| wait.wait_ms > 0).max_by_key(|wait| wait.wait_ms)?;
    let weeks = completed.into_iter()
        .take(4)
        .map(|week| {
            let observed = week
                .waits
                .iter()
                .find(|wait| wait.board == top.board && wait.phase == top.phase);
            let wait_ms = observed.map(|wait| wait.wait_ms);
            StationWeek {
                from: week.from,
                to: week.to,
                wait_ms,
                excluded_cards: week.excluded_cards,
            }
        })
        .collect();
    Some(ConstraintReview {
        board: top.board.clone(),
        phase: top.phase.clone(),
        weeks,
        proposed_fix: format!(
            "Prioritize the oldest queued work at {} / {} before admitting more work upstream; compare waiting at this station next week.",
            top.board, top.phase
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::weekly::Wait;
    use chrono::TimeZone;

    #[test]
    fn constraint_distinguishes_zero_wait_from_no_observation() {
        use crate::flow::{Board, Card, Phase, PhaseKind, Run, RunEnd, RunOutcome, Stay, weekly};

        let board = Board { key: "work".into(), phases: vec![Phase { key: "queue".into(), kind: PhaseKind::Working }] };
        let card = Card { id: "c".into(), board: "work".into(), kind: None, history: vec![Stay { stage: "queue".into(), entered_ms: 0, exited_ms: Some(10) }] };
        let run = Run { card_id: "c".into(), started_ms: 0, end: RunEnd::At { ended_ms: 10, outcome: RunOutcome::Complete } };
        let (zero, _) = weekly::waits(&[board], &[card], &[run], 0, 10);
        assert_eq!(zero.len(), 1);
        assert_eq!(zero[0].wait_ms, 0);
        let start = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let week = |day: i64, waits| Week {
            from: start + chrono::Duration::days(day),
            to: start + chrono::Duration::days(day + 1),
            partial: false,
            waits,
            excluded_cards: 0,
            failures: vec![],
        };
        let current = vec![Wait { board: "work".into(), phase: "queue".into(), wait_ms: 10 }];
        let review = constraint(&[week(2, current), week(1, zero.clone()), week(0, vec![])]).unwrap();
        assert_eq!(review.weeks.iter().map(|week| week.wait_ms).collect::<Vec<_>>(), vec![Some(10), Some(0), None]);
        assert!(constraint(&[week(0, zero)]).is_none());
    }

    #[test]
    fn constraint_selects_largest_wait_in_unsorted_observations() {
        let from = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let week = Week {
            from,
            to: from + chrono::Duration::days(1),
            partial: false,
            waits: vec![
                Wait { board: "small".into(), phase: "queue".into(), wait_ms: 5 },
                Wait { board: "large".into(), phase: "review".into(), wait_ms: 50 },
            ],
            excluded_cards: 0,
            failures: vec![],
        };
        let review = constraint(&[week]).unwrap();
        assert_eq!((&*review.board, &*review.phase), ("large", "review"));
        assert_eq!(review.weeks[0].wait_ms, Some(50));
    }

    #[test]
    fn constraint_uses_latest_four_completed_weeks_regardless_of_input_order() {
        let weeks: Vec<_> = (1..=5).map(|day| {
            let from = Utc.with_ymd_and_hms(2026, 12, day, 0, 0, 0).unwrap();
            Week {
                from,
                to: from + chrono::Duration::days(1),
                partial: false,
                waits: vec![Wait { board: format!("board-{day}"), phase: "queue".into(), wait_ms: i64::from(day) }],
                excluded_cards: 0,
                failures: vec![],
            }
        }).collect();
        let review = constraint(&weeks).unwrap();
        assert_eq!(review.board, "board-5");
        assert_eq!(review.weeks.iter().map(|week| week.from).collect::<Vec<_>>(),
            weeks[1..].iter().rev().map(|week| week.from).collect::<Vec<_>>());
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthlyGoals {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub goals: Vec<GoalProgress>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalProgress {
    pub id: String,
    pub title: String,
    pub key_results: Vec<KeyResultProgress>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyResultProgress {
    pub id: String,
    pub metric: Metric,
    pub target_percent: f64,
    pub progress_percent: Measure,
    pub cards: Option<CardPublishes>,
    pub previous_cards: Option<CardPublishes>,
    pub runs: Option<GoalRuns>,
    pub previous_runs: Option<GoalRuns>,
}
