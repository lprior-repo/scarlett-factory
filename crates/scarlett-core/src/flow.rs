use serde::Serialize;
use std::collections::BTreeMap;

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
    pub efficiency: Option<f64>,
    pub phases: Vec<PhaseFlow>,
    pub constraint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlowReport {
    pub window: Window,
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

fn board_flow(board: &Board, cards: &[&Card], window: Window) -> BoardFlow {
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
    let mut working_total = 0i64;
    let mut flow_total = 0i64;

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
        flow_total = flow_total.saturating_add(flow_time);
        // Resolved stays are ordered by start. Count each elapsed working
        // interval once even when the card was in multiple working phases.
        let mut covered_until = flow_start;
        for s in &stays {
            if kind_of(s.phase) == Some(PhaseKind::Working) {
                let end = s.end.min(completed_at);
                working_total = working_total.saturating_add(overlap(
                    s.start,
                    end,
                    covered_until,
                    completed_at,
                ));
                covered_until = covered_until.max(end);
            }
        }
    }

    flow_times.sort_unstable();
    let efficiency = if flow_total > 0 {
        Some((working_total as f64 / flow_total as f64).clamp(0.0, 1.0))
    } else {
        None
    };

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
        phases,
        constraint,
    }
}

pub fn compute_flow(boards: &[Board], cards: &[Card], window: Window) -> FlowReport {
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
            board_flow(b, &mine, window)
        })
        .collect();
    FlowReport {
        window,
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
                window
            ),
            historical
        );
        assert_eq!(
            compute_flow(
                &[board],
                &[card],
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

pub fn efficiency_upper_bound_percent(value: f64) -> String {
    format!("{:.1}%", (value * 1000.0).ceil() / 10.0)
}

#[cfg(test)]
mod efficiency_display_tests {
    use super::efficiency_upper_bound_percent;

    #[test]
    fn preserves_fractional_upper_bounds() {
        assert_eq!(efficiency_upper_bound_percent(0.0), "0.0%");
        assert_eq!(efficiency_upper_bound_percent(0.004), "0.4%");
        assert_eq!(efficiency_upper_bound_percent(0.00001), "0.1%");
        assert_eq!(efficiency_upper_bound_percent(0.00401), "0.5%");
        assert_eq!(efficiency_upper_bound_percent(1.0), "100.0%");
        for n in 0..=10000 {
            let fraction = f64::from(n) / 10000.0;
            let text = efficiency_upper_bound_percent(fraction);
            let displayed: f64 = text.trim_end_matches('%').parse().unwrap();
            assert!(displayed + 1e-10 >= fraction * 100.0);
        }
    }
}
