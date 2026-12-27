use serde::Serialize;
use std::collections::BTreeMap;

pub mod weekly;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

impl PhaseKind {
    pub fn parse(s: &str) -> Option<PhaseKind> {
        match s {
            "resting" => Some(PhaseKind::Resting),
            "working" => Some(PhaseKind::Working),
            "terminal" => Some(PhaseKind::Terminal),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Phase {
    pub key: String,
    pub kind: PhaseKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    pub key: String,
    pub phases: Vec<Phase>,
}

impl Board {
    pub fn completed_phase(&self) -> Option<&str> {
        let terminal = |key: &str| {
            self.phases
                .iter()
                .any(|p| p.kind == PhaseKind::Terminal && p.key == key)
        };
        if self.key == "work" && terminal("done") && terminal("canceled") {
            return Some("done");
        }
        self.phases
            .iter()
            .find(|p| p.kind == PhaseKind::Terminal)
            .map(|p| p.key.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stay {
    pub stage: String,
    pub entered_ms: i64,
    pub exited_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    pub board: String,
    pub kind: Option<String>,
    pub history: Vec<Stay>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Complete,
    Error,
    Interrupted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// The run has not ended yet.
    Open,
    At {
        ended_ms: i64,
        outcome: RunOutcome,
    },
    /// The run is over, but nothing recorded when or how it ended.
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub card_id: String,
    pub started_ms: i64,
    pub end: RunEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Window {
    pub since_ms: i64,
    pub until_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PhaseFlow {
    pub key: String,
    pub kind: PhaseKind,
    pub load: u32,
    pub dwell_ms: i64,
    pub flow_dwell_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoardFlow {
    pub board: String,
    pub completed: u32,
    pub completed_by_kind: BTreeMap<String, u32>,
    pub flow_time_p50_ms: Option<i64>,
    pub flow_time_p85_ms: Option<i64>,
    pub flow_time_count: u32,
    /// Recorded run time over flow time, for the cards in `efficiency_count`.
    pub efficiency: Option<f64>,
    pub efficiency_count: u32,
    pub phases: Vec<PhaseFlow>,
    pub constraint: Option<String>,
}

/// Outcomes, at the cutoff, of the runs that started inside the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct RunFlow {
    pub started: u32,
    pub complete: u32,
    pub error: u32,
    pub interrupted: u32,
    pub unknown: u32,
    pub running: u32,
    /// Complete runs over every run that is no longer running.
    pub success_rate: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlowReport {
    pub window: Window,
    pub runs: RunFlow,
    pub boards: Vec<BoardFlow>,
    pub unknown_board_cards: u32,
    pub unknown_phase_stays: u32,
}

struct Resolved {
    phase: usize,
    start: i64,
    end: i64,
    open_at_cutoff: bool,
}

fn resolve(board: &Board, card: &Card, until_ms: i64) -> Vec<Resolved> {
    let mut stays: Vec<(usize, &Stay)> = card
        .history
        .iter()
        .filter(|s| s.entered_ms <= until_ms)
        .filter_map(|s| {
            board
                .phases
                .iter()
                .position(|p| p.key == s.stage)
                .map(|i| (i, s))
        })
        .collect();
    stays.sort_by_key(|(_, stay)| {
        (
            stay.entered_ms,
            stay.exited_ms.is_none(),
            stay.exited_ms,
            stay.stage.as_str(),
        )
    });
    stays
        .iter()
        .map(|(phase, stay)| {
            let exit = stay.exited_ms.or_else(|| {
                let next = stays.partition_point(|(_, next)| next.entered_ms <= stay.entered_ms);
                stays.get(next).map(|(_, next)| next.entered_ms)
            });
            Resolved {
                phase: *phase,
                start: stay.entered_ms,
                end: exit.unwrap_or(until_ms).max(stay.entered_ms),
                open_at_cutoff: exit.is_none_or(|end| end > until_ms),
            }
        })
        .collect()
}

fn overlap(start: i64, end: i64, from: i64, to: i64) -> i64 {
    let lo = start.max(from);
    let hi = end.min(to);
    hi.saturating_sub(lo).max(0)
}

fn nearest_rank(sorted: &[i64], percent: usize) -> Option<i64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let rank = n.saturating_mul(percent).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied()
}

/// Time between `from` and `to` in which at least one run was active, or `None`
/// when no run was recorded by `to` or one of them has no known end.
fn active_time(runs: &[&Run], from: i64, to: i64) -> Option<i64> {
    let mut spans = Vec::with_capacity(runs.len());
    for run in runs.iter().filter(|run| run.started_ms <= to) {
        let end = match run.end {
            RunEnd::Open => to,
            RunEnd::At { ended_ms, .. } => ended_ms.min(to),
            RunEnd::Lost => return None,
        };
        spans.push((run.started_ms, end));
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_unstable();
    let mut covered_until = from;
    let mut active = 0i64;
    for (start, end) in spans {
        active = active.saturating_add(overlap(start, end, covered_until, to));
        covered_until = covered_until.max(end);
    }
    Some(active)
}

fn run_flow(runs: &[Run], window: Window) -> RunFlow {
    let mut flow = RunFlow::default();
    for run in runs {
        if run.started_ms < window.since_ms || run.started_ms > window.until_ms {
            continue;
        }
        let slot = match run.end {
            RunEnd::Open => &mut flow.running,
            RunEnd::At { ended_ms, .. } if ended_ms > window.until_ms => &mut flow.running,
            RunEnd::At { outcome, .. } => match outcome {
                RunOutcome::Complete => &mut flow.complete,
                RunOutcome::Error => &mut flow.error,
                RunOutcome::Interrupted => &mut flow.interrupted,
                RunOutcome::Unknown => &mut flow.unknown,
            },
            RunEnd::Lost => &mut flow.unknown,
        };
        *slot = slot.saturating_add(1);
        flow.started = flow.started.saturating_add(1);
    }
    let finished = flow.started.saturating_sub(flow.running);
    flow.success_rate = (finished > 0).then(|| f64::from(flow.complete) / f64::from(finished));
    flow
}

fn board_flow(
    board: &Board,
    cards: &[&Card],
    runs: &BTreeMap<&str, Vec<&Run>>,
    window: Window,
) -> BoardFlow {
    let completed_phase = board
        .completed_phase()
        .and_then(|key| board.phases.iter().position(|p| p.key == key));
    let mut ordered: Vec<&Card> = cards.to_vec();
    ordered.sort_by(|a, b| a.id.cmp(&b.id));

    let mut dwell = vec![0i64; board.phases.len()];
    let mut flow_dwell = vec![0i64; board.phases.len()];
    let mut load = vec![0u32; board.phases.len()];
    let mut completed = 0u32;
    let mut by_kind: BTreeMap<String, u32> = BTreeMap::new();
    let mut flow_times: Vec<i64> = Vec::new();
    let mut active_total = 0i64;
    let mut measured_total = 0i64;
    let mut efficiency_count = 0u32;

    for card in ordered {
        let stays = resolve(board, card, window.until_ms);
        let kind_of = |i: usize| board.phases.get(i).map(|p| p.kind);

        for s in &stays {
            if kind_of(s.phase) != Some(PhaseKind::Terminal)
                && let Some(d) = dwell.get_mut(s.phase)
            {
                *d = d.saturating_add(overlap(s.start, s.end, window.since_ms, window.until_ms));
            }
        }

        let mut sitting = vec![false; board.phases.len()];
        for s in &stays {
            if s.open_at_cutoff
                && kind_of(s.phase) != Some(PhaseKind::Terminal)
                && let Some(flag) = sitting.get_mut(s.phase)
            {
                *flag = true;
            }
        }
        for (l, flag) in load.iter_mut().zip(&sitting) {
            if *flag {
                *l = l.saturating_add(1);
            }
        }

        let flow_start = stays
            .iter()
            .find(|s| kind_of(s.phase) == Some(PhaseKind::Working))
            .map(|s| s.start);
        if let Some(flow_start) = flow_start {
            let from = window.since_ms.max(flow_start);
            for s in &stays {
                if kind_of(s.phase) != Some(PhaseKind::Terminal)
                    && let Some(d) = flow_dwell.get_mut(s.phase)
                {
                    *d = d.saturating_add(overlap(s.start, s.end, from, window.until_ms));
                }
            }
        }

        let completed_at = completed_phase
            .and_then(|cp| stays.iter().find(|s| s.phase == cp))
            .map(|s| s.start);
        let Some(completed_at) = completed_at else {
            continue;
        };
        if completed_at < window.since_ms || completed_at > window.until_ms {
            continue;
        }
        completed = completed.saturating_add(1);
        let label = card.kind.clone().unwrap_or_else(|| "untyped".to_owned());
        let slot = by_kind.entry(label).or_insert(0);
        *slot = slot.saturating_add(1);

        let Some(flow_start) = flow_start else {
            continue;
        };
        if flow_start > completed_at {
            continue;
        }
        let flow_time = completed_at.saturating_sub(flow_start);
        flow_times.push(flow_time);
        if flow_time > 0
            && let Some(active) = runs
                .get(card.id.as_str())
                .and_then(|runs| active_time(runs, flow_start, completed_at))
        {
            active_total = active_total.saturating_add(active);
            measured_total = measured_total.saturating_add(flow_time);
            efficiency_count = efficiency_count.saturating_add(1);
        }
    }

    flow_times.sort_unstable();
    let efficiency =
        (measured_total > 0).then(|| (active_total as f64 / measured_total as f64).clamp(0.0, 1.0));

    let phases: Vec<PhaseFlow> = board
        .phases
        .iter()
        .enumerate()
        .map(|(i, p)| PhaseFlow {
            key: p.key.clone(),
            kind: p.kind,
            load: load.get(i).copied().unwrap_or(0),
            dwell_ms: dwell.get(i).copied().unwrap_or(0),
            flow_dwell_ms: flow_dwell.get(i).copied().unwrap_or(0),
        })
        .collect();

    let mut constraint: Option<&PhaseFlow> = None;
    for p in &phases {
        if p.kind == PhaseKind::Terminal || p.flow_dwell_ms <= 0 {
            continue;
        }
        if constraint.is_none_or(|c| p.flow_dwell_ms > c.flow_dwell_ms) {
            constraint = Some(p);
        }
    }
    let constraint = constraint.map(|p| p.key.clone());

    BoardFlow {
        board: board.key.clone(),
        completed,
        completed_by_kind: by_kind,
        flow_time_p50_ms: nearest_rank(&flow_times, 50),
        flow_time_p85_ms: nearest_rank(&flow_times, 85),
        flow_time_count: u32::try_from(flow_times.len()).unwrap_or(u32::MAX),
        efficiency,
        efficiency_count,
        phases,
        constraint,
    }
}

pub fn compute_flow(boards: &[Board], cards: &[Card], runs: &[Run], window: Window) -> FlowReport {
    let mut card_runs: BTreeMap<&str, Vec<&Run>> = BTreeMap::new();
    for run in runs {
        card_runs.entry(&run.card_id).or_default().push(run);
    }
    let unknown = cards
        .iter()
        .filter(|c| !boards.iter().any(|b| b.key == c.board))
        .count();
    let unknown_stays = cards
        .iter()
        .filter_map(|c| boards.iter().find(|b| b.key == c.board).map(|b| (b, c)))
        .map(|(b, c)| {
            c.history
                .iter()
                .filter(|s| s.entered_ms <= window.until_ms)
                .filter(|s| !b.phases.iter().any(|p| p.key == s.stage))
                .count()
        })
        .fold(0usize, usize::saturating_add);
    let boards = boards
        .iter()
        .map(|b| {
            let mine: Vec<&Card> = cards.iter().filter(|c| c.board == b.key).collect();
            board_flow(b, &mine, &card_runs, window)
        })
        .collect();
    FlowReport {
        window,
        runs: run_flow(runs, window),
        boards,
        unknown_board_cards: u32::try_from(unknown).unwrap_or(u32::MAX),
        unknown_phase_stays: u32::try_from(unknown_stays).unwrap_or(u32::MAX),
    }
}

#[cfg(test)]
mod same_timestamp_transitions {
    use super::*;

    #[test]
    fn same_timestamp_transitions_keep_zero_duration_and_flow_time() {
        let board = Board {
            key: "work".to_owned(),
            phases: vec![
                Phase {
                    key: "todo".to_owned(),
                    kind: PhaseKind::Resting,
                },
                Phase {
                    key: "build".to_owned(),
                    kind: PhaseKind::Working,
                },
                Phase {
                    key: "review".to_owned(),
                    kind: PhaseKind::Working,
                },
                Phase {
                    key: "done".to_owned(),
                    kind: PhaseKind::Terminal,
                },
            ],
        };
        let card = Card {
            id: "same-time".to_owned(),
            board: "work".to_owned(),
            kind: None,
            history: vec![
                Stay {
                    stage: "todo".to_owned(),
                    entered_ms: 0,
                    exited_ms: Some(10),
                },
                Stay {
                    stage: "build".to_owned(),
                    entered_ms: 10,
                    exited_ms: None,
                },
                Stay {
                    stage: "review".to_owned(),
                    entered_ms: 10,
                    exited_ms: None,
                },
                Stay {
                    stage: "done".to_owned(),
                    entered_ms: 20,
                    exited_ms: None,
                },
            ],
        };
        let report = compute_flow(
            &[board],
            &[card],
            &[],
            Window {
                since_ms: 0,
                until_ms: 100,
            },
        );
        let board = &report.boards[0];
        assert_eq!(board.phases[1].dwell_ms, 10);
        assert_eq!(board.phases[2].dwell_ms, 10);
        assert_eq!(board.flow_time_p50_ms, Some(10));
        assert_eq!(board.flow_time_count, 1);
    }
}
#[cfg(test)]
mod unknown_cutoff {
    use super::*;

    #[test]
    fn future_unknown_phase_does_not_rewrite_old_report() {
        let board = Board {
            key: "work".into(),
            phases: vec![],
        };
        let mut card = Card {
            id: "x".into(),
            board: "work".into(),
            kind: None,
            history: vec![Stay {
                stage: "at-cutoff".into(),
                entered_ms: 10,
                exited_ms: None,
            }],
        };
        let window = Window {
            since_ms: 1,
            until_ms: 10,
        };
        let historical = compute_flow(
            std::slice::from_ref(&board),
            std::slice::from_ref(&card),
            &[],
            window,
        );
        assert_eq!(historical.unknown_phase_stays, 1);
        card.history.push(Stay {
            stage: "future".into(),
            entered_ms: 11,
            exited_ms: None,
        });
        assert_eq!(
            compute_flow(
                std::slice::from_ref(&board),
                std::slice::from_ref(&card),
                &[],
                window
            ),
            historical
        );
        assert_eq!(
            compute_flow(
                &[board],
                &[card],
                &[],
                Window {
                    until_ms: 11,
                    ..window
                }
            )
            .unknown_phase_stays,
            2
        );
    }
}

pub fn percent(fraction: f64) -> String {
    format!("{:.1}%", fraction * 100.0)
}
