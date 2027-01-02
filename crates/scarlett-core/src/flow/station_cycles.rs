use super::{Board, PhaseKind, Resolved, Window, nearest_rank};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct StationCycle {
    pub median_ms: i64,
    pub samples: usize,
}

pub(super) fn record(board: &Board, stays: &[Resolved], window: Window, by_phase: &mut [Vec<i64>]) {
    for pair in stays.windows(2) {
        let [from, to] = pair else { continue };
        if from.open_at_cutoff
            || from.end != to.start
            || from.end < window.since_ms
            || from.end > window.until_ms
            || from.phase == to.phase
            || ![from.phase, to.phase].into_iter().all(|index| {
                board.phases.get(index).is_some_and(|phase| phase.kind == PhaseKind::Working)
            })
        {
            continue;
        }
        if let Some(samples) = by_phase.get_mut(from.phase) {
            samples.push(from.end.saturating_sub(from.start));
        }
    }
}

pub(super) fn summarize(samples: &mut [i64]) -> Option<StationCycle> {
    samples.sort_unstable();
    Some(StationCycle {
        median_ms: nearest_rank(samples, 50)?,
        samples: samples.len(),
    })
}
