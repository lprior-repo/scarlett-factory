use super::{Board, Card, PhaseKind, PreparedFlow, Resolved, Run, RunEnd, active_time};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wait {
    pub board: String,
    pub phase: String,
    pub wait_ms: i64,
}

pub fn waits(
    boards: &[Board],
    cards: &[Card],
    runs: &[Run],
    from: i64,
    to: i64,
) -> (Vec<Wait>, usize) {
    let (by_card, lost_at) = index_runs(runs, from, to);
    let prepared = PreparedFlow::new(boards, cards, runs);
    let mut totals = BTreeMap::<(&str, &str), i64>::new();
    let mut excluded = 0;
    for (card_index, card) in cards.iter().enumerate() {
        let Some(board) = boards.iter().find(|b| b.key == card.board) else {
            continue;
        };
        let runs = match by_card.get(card.id.as_str()) {
            Some(runs) => runs.as_slice(),
            None => &[],
        };
        let cutoff = match lost_at.get(card.id.as_str()) {
            Some(cutoff) => *cutoff,
            None => to,
        };
        let stays = prepared.resolve_card(card_index, to);
        if accumulate_card(board, &stays, runs, from, to, cutoff, &mut totals) {
            excluded += 1;
        }
    }
    let mut waits: Vec<_> = totals
        .into_iter()
        .map(|((board, phase), wait_ms)| Wait {
            board: board.to_owned(),
            phase: phase.to_owned(),
            wait_ms,
        })
        .collect();
    waits.sort_by_key(|wait| std::cmp::Reverse(wait.wait_ms));
    (waits, excluded)
}

fn index_runs<'a>(
    runs: &'a [Run],
    from: i64,
    to: i64,
) -> (BTreeMap<&'a str, Vec<&'a Run>>, BTreeMap<&'a str, i64>) {
    let mut by_card = BTreeMap::<&str, Vec<&Run>>::new();
    let mut lost_at = BTreeMap::new();
    for run in runs.iter().filter(|run| run.started_ms < to) {
        if run.end == RunEnd::Lost {
            let cutoff = lost_at.entry(run.card_id.as_str()).or_insert(to);
            *cutoff = (*cutoff).min(run.started_ms);
        } else if !matches!(run.end, RunEnd::At { ended_ms, .. } if ended_ms <= from) {
            by_card.entry(&run.card_id).or_default().push(run);
        }
    }
    (by_card, lost_at)
}

fn accumulate_card<'a>(
    board: &'a Board,
    stays: &[Resolved],
    runs: &[&Run],
    from: i64,
    to: i64,
    cutoff: i64,
    totals: &mut BTreeMap<(&'a str, &'a str), i64>,
) -> bool {
    let mut covered = BTreeMap::new();
    let mut incomplete = false;
    for stay in stays {
        let Some(phase) = board.phases.get(stay.phase) else {
            continue;
        };
        let start = stay
            .start
            .max(from)
            .max(*covered.entry(stay.phase).or_insert(from));
        let end = stay.end.min(to);
        if start >= end || phase.kind == PhaseKind::Terminal {
            continue;
        }
        incomplete |= end > cutoff;
        let end = end.min(cutoff);
        if start >= end {
            continue;
        }
        covered.insert(stay.phase, end);
        let active = match active_time(runs, start, end) {
            Some(active) => active,
            None => 0,
        };
        let idle = end.saturating_sub(start).saturating_sub(active);
        if idle > 0 {
            let entry = totals.entry((&board.key, &phase.key)).or_default();
            *entry = entry.saturating_add(idle);
        }
    }
    incomplete
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{Phase, RunOutcome, Stay};

    #[test]
    fn missing_end_keeps_known_wait_before_the_run() {
        let board = Board {
            key: "work".into(),
            phases: vec![Phase {
                key: "queue".into(),
                kind: PhaseKind::Resting,
            }],
        };
        let card = Card {
            id: "c".into(),
            board: board.key.clone(),
            kind: None,
            history: vec![Stay {
                stage: "queue".into(),
                entered_ms: 0,
                exited_ms: None,
            }],
        };
        let run = Run {
            card_id: card.id.clone(),
            started_ms: 30,
            end: RunEnd::Lost,
        };
        let (result, excluded) = waits(&[board], &[card], &[run], 10, 100);
        assert_eq!(excluded, 1);
        assert_eq!(result[0].wait_ms, 20);
    }

    #[test]
    fn overlapping_build_runs_do_not_hide_the_review_queue() {
        let board = Board {
            key: "work".into(),
            phases: [
                ("build", PhaseKind::Working),
                ("review", PhaseKind::Resting),
                ("done", PhaseKind::Terminal),
            ]
            .map(|(key, kind)| Phase {
                key: key.into(),
                kind,
            })
            .into(),
        };
        let card = Card {
            id: "c".into(),
            board: board.key.clone(),
            kind: None,
            history: [("build", 0), ("review", 80), ("done", 100)]
                .map(|(stage, entered_ms)| Stay {
                    stage: stage.into(),
                    entered_ms,
                    exited_ms: None,
                })
                .into(),
        };
        let runs = [(15, 60), (50, 75)].map(|(started_ms, ended_ms)| Run {
            card_id: card.id.clone(),
            started_ms,
            end: RunEnd::At {
                ended_ms,
                outcome: RunOutcome::Complete,
            },
        });
        let (result, excluded) = waits(&[board], &[card], &runs, 10, 120);
        assert_eq!(excluded, 0);
        assert_eq!(
            result
                .iter()
                .map(|w| (w.phase.as_str(), w.wait_ms))
                .collect::<Vec<_>>(),
            [("review", 20), ("build", 10)]
        );
    }
}
