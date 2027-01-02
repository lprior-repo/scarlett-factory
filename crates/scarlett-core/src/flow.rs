use serde::Serialize;
use std::collections::BTreeMap;
pub mod weekly;
mod station_cycles;
pub use station_cycles::StationCycle;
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
    Open,
    At { ended_ms: i64, outcome: RunOutcome },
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle: Option<StationCycle>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoardFlow {
    pub board: String,
    pub completed: u32,
    pub completed_by_kind: BTreeMap<String, u32>,
    pub flow_time_p50_ms: Option<i64>,
    pub flow_time_p85_ms: Option<i64>,
    pub flow_time_count: u32,
    pub efficiency: Option<f64>,
    pub efficiency_count: u32,
    pub phases: Vec<PhaseFlow>,
    pub constraint: Option<String>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct RunFlow {
    pub started: u32,
    pub complete: u32,
    pub error: u32,
    pub interrupted: u32,
    pub unknown: u32,
    pub running: u32,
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
pub(super) struct Resolved {
    phase: usize,
    start: i64,
    end: i64,
    open_at_cutoff: bool,
}
struct PreparedStay<'a> {
    entered_ms: i64,
    exited_ms: Option<i64>,
    phase: Option<usize>,
    stage: &'a str,
}
struct PreparedCard<'a> {
    card: &'a Card,
    board: Option<usize>,
    stays: Vec<PreparedStay<'a>>,
}
pub struct PreparedFlow<'a> {
    boards: &'a [Board],
    cards: Vec<PreparedCard<'a>>,
    board_cards: Vec<Vec<usize>>,
    card_runs: BTreeMap<&'a str, Vec<&'a Run>>,
    all_runs: Vec<&'a Run>,
    completed_phase: Vec<Option<usize>>,
    unknown_board_cards: u32,
}
fn resolve(card: &PreparedCard<'_>, until_ms: i64) -> Vec<Resolved> {
    let end = card
        .stays
        .partition_point(|stay| stay.entered_ms <= until_ms);
    card.stays
        .iter()
        .take(end)
        .enumerate()
        .filter_map(|(index, stay)| {
            let phase = stay.phase?;
            let exit = stay.exited_ms.or_else(|| {
                card.stays
                    .iter()
                    .take(end)
                    .skip(index + 1)
                    .find(|next| next.phase.is_some() && next.entered_ms > stay.entered_ms)
                    .map(|next| next.entered_ms)
            });
            let end = match exit {
                Some(exit) => exit,
                None => until_ms,
            };
            Some(Resolved {
                phase,
                start: stay.entered_ms,
                end: end.max(stay.entered_ms),
                open_at_cutoff: exit.is_none_or(|end| end > until_ms),
            })
        })
        .collect()
}
impl<'a> PreparedFlow<'a> {
    pub fn new(boards: &'a [Board], cards: &'a [Card], runs: &'a [Run]) -> Self {
        let mut card_runs = BTreeMap::new();
        for run in runs {
            card_runs
                .entry(run.card_id.as_str())
                .or_insert_with(Vec::new)
                .push(run);
        }
        let mut board_cards = vec![Vec::new(); boards.len()];
        let mut prepared = Vec::with_capacity(cards.len());
        let mut unknown_board_cards = 0u32;
        for card in cards {
            let board = boards.iter().position(|board| board.key == card.board);
            if let Some(index) = board
                && let Some(indices) = board_cards.get_mut(index)
            {
                indices.push(prepared.len());
            } else {
                unknown_board_cards = unknown_board_cards.saturating_add(1);
            }
            let mut stays: Vec<_> = card
                .history
                .iter()
                .map(|stay| PreparedStay {
                    entered_ms: stay.entered_ms,
                    exited_ms: stay.exited_ms,
                    phase: board.and_then(|index| {
                        boards.get(index).and_then(|board| {
                            board
                                .phases
                                .iter()
                                .position(|phase| phase.key == stay.stage)
                        })
                    }),
                    stage: stay.stage.as_str(),
                })
                .collect();
            stays.sort_by_key(|stay| {
                (
                    stay.entered_ms,
                    stay.exited_ms.is_none(),
                    stay.exited_ms,
                    stay.stage,
                )
            });
            prepared.push(PreparedCard { card, board, stays });
        }
        let completed_phase = boards
            .iter()
            .map(|board| {
                board
                    .completed_phase()
                    .and_then(|key| board.phases.iter().position(|phase| phase.key == key))
            })
            .collect();
        let all_runs = runs.iter().collect();
        Self {
            boards,
            cards: prepared,
            board_cards,
            card_runs,
            all_runs,
            completed_phase,
            unknown_board_cards,
        }
    }
    pub(super) fn resolve_card(&self, index: usize, until_ms: i64) -> Vec<Resolved> {
        match self.cards.get(index) {
            Some(card) => resolve(card, until_ms),
            None => Vec::new(),
        }
    }
    pub fn compute(&self, window: Window) -> FlowReport {
        let unknown_phase_stays = self
            .cards
            .iter()
            .filter(|card| card.board.is_some())
            .map(|card| {
                card.stays
                    .iter()
                    .filter(|stay| stay.entered_ms <= window.until_ms && stay.phase.is_none())
                    .count()
            })
            .fold(0usize, usize::saturating_add);
        let boards = self
            .boards
            .iter()
            .enumerate()
            .map(|(index, board)| board_flow(self, index, board, window))
            .collect();
        FlowReport {
            window,
            runs: run_flow(self.all_runs.iter().copied(), window),
            boards,
            unknown_board_cards: self.unknown_board_cards,
            unknown_phase_stays: match u32::try_from(unknown_phase_stays) {
                Ok(count) => count,
                Err(_) => u32::MAX,
            },
        }
    }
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
fn run_flow<'a>(runs: impl IntoIterator<Item = &'a Run>, window: Window) -> RunFlow {
    let mut flow = RunFlow {
        started: 0,
        complete: 0,
        error: 0,
        interrupted: 0,
        unknown: 0,
        running: 0,
        success_rate: None,
    };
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
    prepared: &PreparedFlow<'_>,
    board_index: usize,
    board: &Board,
    window: Window,
) -> BoardFlow {
    let completed_phase = match prepared.completed_phase.get(board_index) {
        Some(phase) => *phase,
        None => None,
    };
    let mut ordered = match prepared.board_cards.get(board_index) {
        Some(indices) => indices.clone(),
        None => Vec::new(),
    };
    ordered.sort_by(|a, b| {
        let a_id = prepared.cards.get(*a).map(|card| &card.card.id);
        let b_id = prepared.cards.get(*b).map(|card| &card.card.id);
        a_id.cmp(&b_id)
    });
    let mut totals = BoardTotals::new(board.phases.len());
    for (card_number, card_index) in ordered.into_iter().enumerate() {
        let Some(card) = prepared.cards.get(card_index) else {
            continue;
        };
        card_flow(
            prepared,
            board,
            card,
            card_number,
            window,
            completed_phase,
            &mut totals,
        );
    }
    finish_board_flow(board, totals)
}

struct BoardTotals {
    dwell: Vec<i64>,
    flow_dwell: Vec<i64>,
    station_cycles: Vec<Vec<i64>>,
    load: Vec<u32>,
    sitting: Vec<u32>,
    completed: u32,
    by_kind: BTreeMap<String, u32>,
    flow_times: Vec<i64>,
    active_total: i64,
    measured_total: i64,
    efficiency_count: u32,
}

impl BoardTotals {
    fn new(phase_count: usize) -> Self {
        Self {
            dwell: vec![0i64; phase_count],
            flow_dwell: vec![0i64; phase_count],
            station_cycles: vec![Vec::new(); phase_count],
            load: vec![0u32; phase_count],
            sitting: vec![0u32; phase_count],
            completed: 0,
            by_kind: BTreeMap::new(),
            flow_times: Vec::new(),
            active_total: 0,
            measured_total: 0,
            efficiency_count: 0,
        }
    }
}

fn card_flow(
    prepared: &PreparedFlow<'_>,
    board: &Board,
    card: &PreparedCard<'_>,
    card_number: usize,
    window: Window,
    completed_phase: Option<usize>,
    totals: &mut BoardTotals,
) {
    let stays = resolve(card, window.until_ms);
    let kind_of = |i: usize| board.phases.get(i).map(|p| p.kind);
    station_cycles::record(board, &stays, window, &mut totals.station_cycles);
    for s in &stays {
        if kind_of(s.phase) != Some(PhaseKind::Terminal)
            && let Some(d) = totals.dwell.get_mut(s.phase)
        {
            *d = d.saturating_add(overlap(s.start, s.end, window.since_ms, window.until_ms));
        }
    }
    let marker = match u32::try_from(card_number) {
        Ok(number) => number.saturating_add(1),
        Err(_) => u32::MAX,
    };
    for s in &stays {
        if s.open_at_cutoff
            && kind_of(s.phase) != Some(PhaseKind::Terminal)
            && let Some(flag) = totals.sitting.get_mut(s.phase)
            && *flag != marker
        {
            *flag = marker;
            if let Some(l) = totals.load.get_mut(s.phase) {
                *l = l.saturating_add(1);
            }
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
                && let Some(d) = totals.flow_dwell.get_mut(s.phase)
            {
                *d = d.saturating_add(overlap(s.start, s.end, from, window.until_ms));
            }
        }
    }
    record_completion(
        prepared,
        card,
        window,
        completed_phase,
        flow_start,
        &stays,
        totals,
    );
}

fn record_completion(
    prepared: &PreparedFlow<'_>,
    card: &PreparedCard<'_>,
    window: Window,
    completed_phase: Option<usize>,
    flow_start: Option<i64>,
    stays: &[Resolved],
    totals: &mut BoardTotals,
) {
    let completed_at = completed_phase
        .and_then(|cp| stays.iter().find(|s| s.phase == cp))
        .map(|s| s.start);
    let Some(completed_at) = completed_at else {
        return;
    };
    if completed_at < window.since_ms || completed_at > window.until_ms {
        return;
    }
    totals.completed = totals.completed.saturating_add(1);
    let label = match &card.card.kind {
        Some(kind) => kind.clone(),
        None => "untyped".to_owned(),
    };
    let slot = totals.by_kind.entry(label).or_insert(0);
    *slot = slot.saturating_add(1);
    let Some(flow_start) = flow_start else {
        return;
    };
    if flow_start > completed_at {
        return;
    }
    let flow_time = completed_at.saturating_sub(flow_start);
    totals.flow_times.push(flow_time);
    if flow_time > 0
        && let Some(active) = prepared
            .card_runs
            .get(card.card.id.as_str())
            .and_then(|runs| active_time(runs, flow_start, completed_at))
    {
        totals.active_total = totals.active_total.saturating_add(active);
        totals.measured_total = totals.measured_total.saturating_add(flow_time);
        totals.efficiency_count = totals.efficiency_count.saturating_add(1);
    }
}

fn finish_board_flow(board: &Board, mut totals: BoardTotals) -> BoardFlow {
    totals.flow_times.sort_unstable();
    let efficiency = (totals.measured_total > 0)
        .then(|| (totals.active_total as f64 / totals.measured_total as f64).clamp(0.0, 1.0));
    let phases: Vec<PhaseFlow> = board
        .phases
        .iter()
        .enumerate()
        .map(|(i, p)| PhaseFlow {
            key: p.key.clone(),
            kind: p.kind,
            load: match totals.load.get(i) {
                Some(load) => *load,
                None => 0,
            },
            dwell_ms: match totals.dwell.get(i) {
                Some(dwell) => *dwell,
                None => 0,
            },
            flow_dwell_ms: match totals.flow_dwell.get(i) {
                Some(dwell) => *dwell,
                None => 0,
            },
            cycle: totals.station_cycles.get_mut(i)
                .and_then(|samples| station_cycles::summarize(samples)),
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
        completed: totals.completed,
        completed_by_kind: totals.by_kind,
        flow_time_p50_ms: nearest_rank(&totals.flow_times, 50),
        flow_time_p85_ms: nearest_rank(&totals.flow_times, 85),
        flow_time_count: match u32::try_from(totals.flow_times.len()) {
            Ok(count) => count,
            Err(_) => u32::MAX,
        },
        efficiency,
        efficiency_count: totals.efficiency_count,
        phases,
        constraint,
    }
}
pub fn compute_flow(boards: &[Board], cards: &[Card], runs: &[Run], window: Window) -> FlowReport {
    PreparedFlow::new(boards, cards, runs).compute(window)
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
mod prepared_cutoffs {
    use super::*;
    #[test]
    fn prepared_view_preserves_metrics_across_cutoffs() {
        let board = Board {
            key: "work".into(),
            phases: vec![
                Phase {
                    key: "doing".into(),
                    kind: PhaseKind::Working,
                },
                Phase {
                    key: "done".into(),
                    kind: PhaseKind::Terminal,
                },
            ],
        };
        let card = Card {
            id: "card".into(),
            board: "work".into(),
            kind: None,
            history: vec![
                Stay {
                    stage: "doing".into(),
                    entered_ms: 10,
                    exited_ms: Some(20),
                },
                Stay {
                    stage: "done".into(),
                    entered_ms: 20,
                    exited_ms: None,
                },
            ],
        };
        let boards = vec![board];
        let cards = vec![card];
        let runs = Vec::new();
        let prepared = PreparedFlow::new(&boards, &cards, &runs);
        let early = prepared.compute(Window {
            since_ms: 0,
            until_ms: 15,
        });
        let late = prepared.compute(Window {
            since_ms: 0,
            until_ms: 25,
        });
        assert_eq!(early.boards[0].completed, 0);
        assert_eq!(early.boards[0].phases[0].dwell_ms, 5);
        assert_eq!(late.boards[0].completed, 1);
        assert_eq!(late.boards[0].flow_time_p50_ms, Some(10));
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
