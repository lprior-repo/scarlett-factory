use scarlett_core::flow::{Board, Card, Phase, PhaseKind, Stay, Window, compute_flow};

#[test]
fn counts_full_cycles_only_for_direct_working_station_handoffs() -> Result<(), serde_json::Error> {
    let board = Board {
        key: "work".to_owned(),
        phases: [
            ("build", PhaseKind::Working),
            ("review", PhaseKind::Working),
            ("queue", PhaseKind::Resting),
            ("done", PhaseKind::Terminal),
        ]
        .map(|(key, kind)| Phase { key: key.to_owned(), kind })
        .to_vec(),
    };
    let card = |id: &str, history: &[(&str, i64, Option<i64>)]| Card {
        id: id.to_owned(),
        board: board.key.clone(),
        kind: None,
        history: history.iter().map(|&(stage, entered_ms, exited_ms)| Stay {
            stage: stage.to_owned(), entered_ms, exited_ms,
        }).collect(),
    };
    let cards = [
        card("crosses-window", &[("build", 0, Some(50)), ("review", 50, Some(80)), ("done", 80, None)]),
        card("rework", &[("review", 48, Some(80)), ("build", 80, None)]),
        card("queue", &[("build", 40, Some(60)), ("queue", 60, Some(70)), ("review", 70, None)]),
        card("gap", &[("build", 40, Some(61)), ("review", 65, None)]),
        card("open", &[("build", 40, None)]),
        card("after-window", &[("build", 85, Some(95)), ("review", 95, None)]),
    ];
    let report = serde_json::to_value(compute_flow(&[board], &cards, &[], Window { since_ms: 45, until_ms: 90 }))?;
    let phases = &report["boards"][0]["phases"];
    assert_eq!(phases[0]["cycle"], serde_json::json!({"median_ms": 50, "samples": 1}));
    assert_eq!(phases[1]["cycle"], serde_json::json!({"median_ms": 32, "samples": 1}));
    assert!(phases[2].get("cycle").is_none());
    assert!(phases[3].get("cycle").is_none());
    Ok(())
}
