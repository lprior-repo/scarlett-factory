use super::*;
use scarlett_core::daily::reviews::{GoalProgress, KeyResultProgress, StationWeek};
use scarlett_core::goals::Metric;

fn fixture(_: ()) -> Element {
    let from = chrono::DateTime::<chrono::Utc>::default();
    let to = from + chrono::Duration::days(7);
    let station = ConstraintReview {
        board: "Delivery".into(),
        phase: "Review queue".into(),
        weeks: vec![
            StationWeek {
                from,
                to,
                wait_ms: Some(7_200_000),
                excluded_cards: 1,
            },
            StationWeek {
                from: from - chrono::Duration::days(7),
                to: from,
                wait_ms: None,
                excluded_cards: 1,
            },
        ],
        proposed_fix: "Review the oldest item first".into(),
    };
    let result = |id: &str, metric, previous, current| KeyResultProgress {
        id: id.into(),
        metric,
        target_percent: Some(85.0),
        progress_percent: Measure::of(&[previous, current]),
        assessment: None,
        previous_assessment: None,
        cards: None,
        previous_cards: None,
        runs: None,
        previous_runs: None,
    };
    let monthly = MonthlyGoals {
        from,
        to,
        improvement_share_percent: 20,
        improvement_started: 1,
        total_started: 5,
        goals: vec![GoalProgress {
            id: "delivery".into(),
            title: "Reliable delivery".into(),
            flow: None,
            key_results: vec![
                result(
                    "unaided",
                    Metric::CardsPublishedUnaided,
                    Some(70.0),
                    Some(80.0),
                ),
                result("success", Metric::RunSuccess, None, None),
                KeyResultProgress {
                    id: "quality".into(), metric: Metric::HumanJudgment, target_percent: None,
                    progress_percent: Measure::of(&[None, None]),
                    assessment: Some(scarlett_core::goals::Assessment { judgment: scarlett_core::goals::Judgment::MeetsExpectation, assessor: "owner".into(), assessed_at: to }),
                    previous_assessment: Some(scarlett_core::goals::Assessment { judgment: scarlett_core::goals::Judgment::NeedsWork, assessor: "owner".into(), assessed_at: from }),
                    cards: None, previous_cards: None, runs: None, previous_runs: None,
                },
            ],
        }],
    };
    let feedback = vec![scarlett_core::daily::reviews::WeeklyFeedback {
        objective_id: "delivery".into(),
        key_result_id: "quality".into(),
        assessment: scarlett_core::goals::Assessment {
            judgment: scarlett_core::goals::Judgment::NeedsWork,
            assessor: "owner".into(),
            assessed_at: from,
        },
    }];
    rsx! { {constraint(&station)} {monthly_goals(&monthly)} {weekly_feedback(&feedback)} }
}

#[test]
fn review_shows_wait_evidence_and_both_key_results_in_one_goal_row() {
    let mut dom = VirtualDom::new_with_props(fixture, ());
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    assert!(html.contains("Constraint of the week: Delivery / Review queue"));
    assert!(html.contains("2h 0m"));
    assert!(html.contains("some waiting was excluded"));
    assert!(html.contains("Waiting could not be measured"));
    assert!(html.contains("Review the oldest item first"));
    assert_eq!(html.matches("scope=\"row\"").count(), 1);
    assert!(html.contains("80% (+10.0 points since the prior monthly review) · target 85%"));
    assert!(html.contains("Successful finished runs (success): Not measured"));
    assert!(html.contains("Prior review: Needs work"));
    assert!(html.contains("Meets expectation"));
    assert!(html.contains("Weekly review: owner judgment"));
    assert!(html.contains("delivery / quality: Needs work"));
}
