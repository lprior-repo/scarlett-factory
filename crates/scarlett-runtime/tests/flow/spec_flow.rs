#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use proptest::prelude::*;
use scarlett_core::flow::*;

const S: i64 = 1000;

fn work() -> Board {
    let p = |key: &str, kind| Phase {
        key: key.to_owned(),
        kind,
    };
    Board {
        key: "work".to_owned(),
        phases: vec![
            p("intake", PhaseKind::Resting),
            p("triage", PhaseKind::Working),
            p("planning", PhaseKind::Working),
            p("execute", PhaseKind::Working),
            p("pr-review", PhaseKind::Working),
            p("done", PhaseKind::Terminal),
            p("canceled", PhaseKind::Terminal),
        ],
    }
}

fn stay(stage: &str, entered_s: i64, exited_s: Option<i64>) -> Stay {
    Stay {
        stage: stage.to_owned(),
        entered_ms: entered_s * S,
        exited_ms: exited_s.map(|s| s * S),
    }
}

fn card(id: &str, kind: Option<&str>, history: Vec<Stay>) -> Card {
    Card {
        id: id.to_owned(),
        board: "work".to_owned(),
        kind: kind.map(str::to_owned),
        history,
    }
}

fn win() -> Window {
    Window {
        since_ms: -3600 * S,
        until_ms: 2000 * S,
    }
}

fn phase<'a>(b: &'a BoardFlow, key: &str) -> &'a PhaseFlow {
    b.phases.iter().find(|p| p.key == key).unwrap()
}

fn example() -> Vec<Card> {
    vec![
        card(
            "a",
            Some("feature"),
            vec![
                stay("intake", 0, Some(100)),
                stay("triage", 100, Some(160)),
                stay("planning", 160, Some(400)),
                stay("execute", 400, Some(1000)),
                stay("intake", 1000, Some(1300)),
                stay("execute", 1300, Some(1500)),
                stay("pr-review", 1500, Some(1900)),
                stay("done", 1900, None),
            ],
        ),
        card("b", None, vec![stay("intake", 50, None)]),
        card(
            "c",
            Some("bug"),
            vec![stay("intake", 0, Some(10)), stay("execute", 10, None)],
        ),
    ]
}

#[test]
fn spec_101_velocity_counts_cards_completed_in_the_window() {
    let r = compute_flow(&[work()], &example(), &[], win());
    let b = &r.boards[0];
    assert_eq!((b.board.as_str(), b.completed), ("work", 1));
    assert_eq!(b.completed_by_kind.get("feature"), Some(&1));
    assert_eq!(b.completed_by_kind.len(), 1);
    let late = Window {
        since_ms: 1901 * S,
        until_ms: 2000 * S,
    };
    assert_eq!(
        compute_flow(&[work()], &example(), &[], late).boards[0].completed,
        0
    );
}

#[test]
fn spec_101_untyped_cards_and_custom_boards() {
    let mut cards = example();
    cards[0].kind = None;
    let b = &compute_flow(&[work()], &cards, &[], win()).boards[0];
    assert_eq!(b.completed_by_kind.get("untyped"), Some(&1));
    let custom = Board {
        key: "ops".to_owned(),
        phases: vec![
            Phase {
                key: "todo".to_owned(),
                kind: PhaseKind::Resting,
            },
            Phase {
                key: "shipped".to_owned(),
                kind: PhaseKind::Terminal,
            },
            Phase {
                key: "dropped".to_owned(),
                kind: PhaseKind::Terminal,
            },
        ],
    };
    assert_eq!(custom.completed_phase(), Some("shipped"));
    assert_eq!(work().completed_phase(), Some("done"));
    assert_eq!(
        Board {
            key: "x".to_owned(),
            phases: vec![]
        }
        .completed_phase(),
        None
    );
}

#[test]
fn spec_102_flow_time_starts_at_the_first_working_phase() {
    let b = &compute_flow(&[work()], &example(), &[], win()).boards[0];
    assert_eq!(b.flow_time_p50_ms, Some(1800 * S));
    assert_eq!(b.flow_time_p85_ms, Some(1800 * S));
    assert_eq!(b.flow_time_count, 1);
}

#[test]
fn spec_102_percentiles_are_nearest_rank() {
    let cards: Vec<Card> = [10, 20, 30, 40]
        .into_iter()
        .enumerate()
        .map(|(i, secs)| {
            card(
                &format!("k{i}"),
                None,
                vec![stay("execute", 0, Some(secs)), stay("done", secs, None)],
            )
        })
        .collect();
    let b = &compute_flow(&[work()], &cards, &[], win()).boards[0];
    assert_eq!(
        (b.completed, b.flow_time_p50_ms, b.flow_time_p85_ms),
        (4, Some(20 * S), Some(40 * S))
    );
}

#[test]
fn spec_103_dwell_per_phase_and_the_constraint() {
    let b = &compute_flow(&[work()], &example(), &[], win()).boards[0];
    assert_eq!(phase(b, "intake").dwell_ms, 2360 * S);
    assert_eq!(phase(b, "triage").dwell_ms, 60 * S);
    assert_eq!(phase(b, "planning").dwell_ms, 240 * S);
    assert_eq!(phase(b, "execute").dwell_ms, 2790 * S);
    assert_eq!(phase(b, "pr-review").dwell_ms, 400 * S);
    assert_eq!(phase(b, "done").dwell_ms, 0);
    assert_eq!(phase(b, "intake").flow_dwell_ms, 300 * S);
    assert_eq!(phase(b, "execute").flow_dwell_ms, 2790 * S);
    assert_eq!(phase(b, "triage").flow_dwell_ms, 60 * S);
    assert_eq!(b.constraint.as_deref(), Some("execute"));
    let keys: Vec<&str> = b.phases.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "intake",
            "triage",
            "planning",
            "execute",
            "pr-review",
            "done",
            "canceled"
        ]
    );
}

#[test]
fn spec_103_dwell_is_clipped_to_the_window_and_ties_pick_the_earlier_phase() {
    let cards = vec![card(
        "a",
        None,
        vec![
            stay("triage", -4000, Some(-3500)),
            stay("planning", 0, Some(100)),
        ],
    )];
    let b = &compute_flow(&[work()], &cards, &[], win()).boards[0];
    assert_eq!(phase(b, "triage").dwell_ms, 100 * S);
    assert_eq!(phase(b, "planning").dwell_ms, 100 * S);
    assert_eq!(b.constraint.as_deref(), Some("triage"));
}

#[test]
fn spec_104_load_counts_cards_sitting_in_each_phase() {
    let b = &compute_flow(&[work()], &example(), &[], win()).boards[0];
    assert_eq!(phase(b, "intake").load, 1);
    assert_eq!(phase(b, "execute").load, 1);
    assert_eq!(phase(b, "done").load, 0);
    assert_eq!(b.phases.iter().map(|p| p.load).sum::<u32>(), 2);
}

#[test]
fn spec_105_efficiency_is_recorded_run_time_over_flow_time() {
    // Card "a" flows over [100, 1900). Overlapping runs count once, and time
    // before the flow starts or after the card is done does not count.
    let runs = [
        run("a", 1800, ended(1950, RunOutcome::Complete)),
        run("a", 50, ended(200, RunOutcome::Error)),
        run("a", 450, ended(700, RunOutcome::Interrupted)),
        run("a", 400, ended(600, RunOutcome::Unknown)),
        run("a", 1950, RunEnd::Lost),
        run("c", 20, RunEnd::Open),
    ];
    let b = &compute_flow(&[work()], &example(), &runs, win()).boards[0];
    assert_eq!(b.efficiency_count, 1);
    assert!((b.efficiency.unwrap() - 500.0 / 1800.0).abs() < 1e-9);
}

fn run(card: &str, started_s: i64, end: RunEnd) -> Run {
    Run {
        card_id: card.to_owned(),
        started_ms: started_s * S,
        end,
    }
}

fn ended(ended_s: i64, outcome: RunOutcome) -> RunEnd {
    RunEnd::At {
        ended_ms: ended_s * S,
        outcome,
    }
}

#[test]
fn cards_without_measurable_runs_are_left_out_of_efficiency() {
    let cards: Vec<Card> = ["measured", "unrecorded", "lost"]
        .into_iter()
        .map(|id| {
            card(
                id,
                None,
                vec![stay("execute", 0, Some(100)), stay("done", 100, None)],
            )
        })
        .collect();
    let runs = [
        run("measured", 0, ended(25, RunOutcome::Complete)),
        run("lost", 0, ended(10, RunOutcome::Error)),
        run("lost", 20, RunEnd::Lost),
    ];
    let b = &compute_flow(&[work()], &cards, &runs, win()).boards[0];
    assert_eq!((b.flow_time_count, b.efficiency_count), (3, 1));
    assert_eq!(b.efficiency, Some(0.25));
    let none = &compute_flow(&[work()], &cards, &runs[1..], win()).boards[0];
    assert_eq!((none.efficiency, none.efficiency_count), (None, 0));
}

#[test]
fn run_success_counts_every_finished_run_at_the_cutoff() {
    let runs = [
        run("a", 0, ended(10, RunOutcome::Complete)),
        run("a", 20, ended(30, RunOutcome::Error)),
        run("a", 40, ended(50, RunOutcome::Unknown)),
        run("gone", 60, RunEnd::Lost),
        run("a", 70, RunEnd::Open),
        run("a", 80, ended(2001, RunOutcome::Complete)),
        run("a", -3601, ended(5, RunOutcome::Complete)),
        run("a", 2001, ended(2002, RunOutcome::Complete)),
    ];
    let flow = compute_flow(&[work()], &[], &runs, win()).runs;
    assert_eq!(
        flow,
        RunFlow {
            started: 6,
            complete: 1,
            error: 1,
            interrupted: 0,
            unknown: 2,
            running: 2,
            success_rate: Some(0.25),
        }
    );
    let open = compute_flow(&[work()], &[], &runs[4..5], win()).runs;
    assert_eq!((open.running, open.success_rate), (1, None));
}

#[test]
fn spec_106_empty_input_gives_zeros_and_valid_json() {
    let r = compute_flow(&[work()], &[], &[], win());
    let b = &r.boards[0];
    assert_eq!(
        (
            b.completed,
            b.flow_time_p50_ms,
            b.efficiency,
            b.constraint.clone()
        ),
        (0, None, None, None)
    );
    assert_eq!(b.phases.len(), 7);
    let json = serde_json::to_string(&r).unwrap();
    assert!(json.contains("\"flow_time_p50_ms\":null") && json.contains("\"kind\":\"resting\""));
    assert_eq!(
        compute_flow(&[], &example(), &[], win()).unknown_board_cards,
        3
    );
}

#[test]
fn spec_106_missing_exit_and_disorder_never_go_negative() {
    let cards = vec![card(
        "a",
        None,
        vec![
            stay("done", 300, None),
            stay("execute", 100, None),
            stay("triage", 50, Some(20)),
            stay("ghost-phase", 0, Some(5000)),
        ],
    )];
    let b = &compute_flow(&[work()], &cards, &[], win()).boards[0];
    assert_eq!(phase(b, "triage").dwell_ms, 0);
    assert_eq!(phase(b, "execute").dwell_ms, 200 * S);
    assert_eq!((b.completed, b.flow_time_p50_ms), (1, Some(250 * S)));
}

#[test]
fn spec_103_backlog_is_not_the_constraint() {
    let mut cards: Vec<Card> = (0..5)
        .map(|i| card(&format!("p{i}"), None, vec![stay("intake", 0, None)]))
        .collect();
    cards.push(card("w", None, vec![stay("execute", 0, None)]));
    let b = &compute_flow(
        &[work()],
        &cards,
        &[],
        Window {
            since_ms: 0,
            until_ms: 1000 * S,
        },
    )
    .boards[0];
    assert_eq!(
        (
            phase(b, "intake").dwell_ms,
            phase(b, "intake").flow_dwell_ms
        ),
        (5000 * S, 0)
    );
    assert_eq!(
        (
            phase(b, "execute").dwell_ms,
            phase(b, "execute").flow_dwell_ms
        ),
        (1000 * S, 1000 * S)
    );
    assert_eq!(b.constraint.as_deref(), Some("execute"));
}

#[test]
fn spec_104_load_needs_an_open_stay() {
    let cards = vec![
        card("left", None, vec![stay("execute", 0, Some(100))]),
        card(
            "both",
            None,
            vec![stay("intake", 0, None), stay("execute", 0, None)],
        ),
    ];
    let b = &compute_flow(&[work()], &cards, &[], win()).boards[0];
    assert_eq!((phase(b, "intake").load, phase(b, "execute").load), (1, 1));
    assert_eq!(phase(b, "intake").dwell_ms, 2000 * S);
    assert_eq!(phase(b, "execute").dwell_ms, 2100 * S);
}

#[test]
fn spec_106_same_instant_stays_keep_their_time() {
    let cards = vec![card(
        "a",
        None,
        vec![
            stay("triage", 0, Some(100)),
            stay("planning", 100, Some(100)),
            stay("execute", 100, None),
        ],
    )];
    let b = &compute_flow(&[work()], &cards, &[], win()).boards[0];
    assert_eq!(phase(b, "triage").dwell_ms, 100 * S);
    assert_eq!(phase(b, "planning").dwell_ms, 0);
    assert_eq!(phase(b, "execute").dwell_ms, 1900 * S);
    assert_eq!(
        (phase(b, "planning").load, phase(b, "execute").load),
        (0, 1)
    );
    assert_eq!(b.constraint.as_deref(), Some("execute"));
}

#[test]
fn spec_106_sample_size_and_unknown_stays_are_reported() {
    let cards = vec![
        card(
            "x",
            None,
            vec![stay("execute", 0, Some(10)), stay("done", 10, None)],
        ),
        card(
            "y",
            None,
            vec![
                stay("intake", 0, Some(10)),
                stay("done", 10, None),
                stay("review", 5, Some(6)),
            ],
        ),
    ];
    let r = compute_flow(&[work()], &cards, &[], win());
    assert_eq!((r.boards[0].completed, r.boards[0].flow_time_count), (2, 1));
    assert_eq!(r.unknown_phase_stays, 1);
}

fn arb_cards() -> impl Strategy<Value = Vec<Card>> {
    let stages = [
        "intake",
        "triage",
        "planning",
        "execute",
        "pr-review",
        "done",
        "canceled",
        "ghost",
    ];
    let st = (0usize..8, -5000i64..5000, prop::option::of(-5000i64..5000))
        .prop_map(move |(s, e, x)| stay(stages[s], e, x));
    prop::collection::vec(
        (prop::collection::vec(st, 0..10), prop::option::of("[a-c]")),
        0..8,
    )
    .prop_map(|cs| {
        cs.into_iter()
            .enumerate()
            .map(|(i, (h, k))| card(&format!("c{i}"), k.as_deref(), h))
            .collect()
    })
}

proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: proptest::test_runner::Config::default().cases.max(1_000),
        ..proptest::test_runner::Config::default()
    })]
    #[test]
    fn spec_106_any_input_gives_a_sane_report(cards in arb_cards()) {
        let r = compute_flow(&[work()], &cards, &[], Window { since_ms: -2000 * S, until_ms: 2000 * S });
        let b = &r.boards[0];
        prop_assert!(b.phases.iter().all(|p| p.dwell_ms >= 0));
        prop_assert!(b.flow_time_p50_ms.is_none_or(|v| v >= 0));
        prop_assert!(b.flow_time_p85_ms >= b.flow_time_p50_ms);
        prop_assert!(b.efficiency.is_none_or(|e| (0.0..=1.0).contains(&e)));
        prop_assert_eq!(b.completed_by_kind.values().sum::<u32>(), b.completed);
        prop_assert!(b.phases.iter().all(|p| p.load as usize <= cards.len()));
        prop_assert!(b.phases.iter().all(|p| p.flow_dwell_ms >= 0 && p.flow_dwell_ms <= p.dwell_ms));
    }

    #[test]
    fn spec_106_input_order_does_not_matter(cards in arb_cards()) {
        let w = Window { since_ms: -2000 * S, until_ms: 2000 * S };
        let mut other: Vec<Card> = cards.iter().rev().cloned().collect();
        for c in &mut other {
            c.history.reverse();
        }
        prop_assert_eq!(compute_flow(&[work()], &cards, &[], w), compute_flow(&[work()], &other, &[], w));
    }
}
