use scarlett_core::flow::{Board, Card, Phase, PhaseKind, Stay, Window, compute_flow};
use scarlett_runtime::flow::render;

fn phase(key: &str, kind: PhaseKind) -> Phase {
    Phase {
        key: key.into(),
        kind,
    }
}

fn stay(stage: &str, entered_ms: i64, exited_ms: Option<i64>) -> Stay {
    Stay {
        stage: stage.into(),
        entered_ms,
        exited_ms,
    }
}

fn report(history: Vec<Stay>) -> Result<serde_json::Value, serde_json::Error> {
    let board = Board {
        key: "work".into(),
        phases: vec![
            phase("execute", PhaseKind::Working),
            phase("review", PhaseKind::Working),
            phase("done", PhaseKind::Terminal),
        ],
    };
    let card = Card {
        id: "fixture".into(),
        board: "work".into(),
        kind: Some("feature".into()),
        history,
    };
    let report = compute_flow(
        &[board],
        &[card],
        &[],
        Window {
            since_ms: 0,
            until_ms: 10,
        },
    );
    serde_json::from_str(&render(&report, &[], true))
}

fn load(r: &serde_json::Value, name: &str) -> Option<u64> {
    r.pointer("/report/boards/0/phases")?
        .as_array()?
        .iter()
        .find(|row| row.get("key").and_then(serde_json::Value::as_str) == Some(name))?
        .get("load")?
        .as_u64()
}

#[test]
fn later_move_does_not_rewrite_open_load_at_a_past_cutoff() -> Result<(), serde_json::Error> {
    let before = report(vec![stay("execute", 0, None)])?;
    let after = report(vec![stay("execute", 0, Some(20)), stay("done", 20, None)])?;
    assert_eq!(load(&before, "execute"), Some(1));
    assert_eq!(load(&after, "execute"), Some(1));
    assert_eq!(before, after);
    Ok(())
}

#[test]
fn only_the_successor_is_open_at_an_inferred_boundary() -> Result<(), serde_json::Error> {
    let next = report(vec![stay("execute", 0, None), stay("review", 10, None)])?;
    assert_eq!(load(&next, "execute"), Some(0));
    assert_eq!(load(&next, "review"), Some(1));
    Ok(())
}

#[test]
fn terminal_and_explicitly_closed_stays_do_not_add_load() -> Result<(), serde_json::Error> {
    for exit in [Some(9), Some(10), None] {
        let r = report(vec![stay("execute", 0, exit), stay("done", 10, None)])?;
        assert_eq!(load(&r, "execute"), Some(0));
        assert_eq!(load(&r, "done"), Some(0));
        assert_eq!(
            r.pointer("/report/boards/0/completed")
                .and_then(serde_json::Value::as_u64),
            Some(1)
        );
    }
    Ok(())
}

#[test]
fn distinguishes_an_unclosed_stay_from_an_explicit_close_at_the_numeric_limit() {
    let board = Board {
        key: "work".into(),
        phases: vec![phase("execute", PhaseKind::Working)],
    };
    let window = Window {
        since_ms: i64::MAX - 1,
        until_ms: i64::MAX,
    };
    let card = |exit| Card {
        id: "fixture".into(),
        board: "work".into(),
        kind: None,
        history: vec![stay("execute", i64::MAX - 1, exit)],
    };
    let first_load = |r: scarlett_core::flow::FlowReport| {
        r.boards
            .first()
            .and_then(|b| b.phases.first())
            .map(|p| p.load)
    };
    assert_eq!(
        first_load(compute_flow(
            std::slice::from_ref(&board),
            &[card(None)],
            &[],
            window
        )),
        Some(1)
    );
    assert_eq!(
        first_load(compute_flow(&[board], &[card(Some(i64::MAX))], &[], window)),
        Some(0)
    );
}
