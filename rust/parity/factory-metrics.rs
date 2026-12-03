//! Pure Rust core of the Factory Overview metrics.
//!
//! Port of `computeFactoryMetrics` (metrics.js:20-28, 64-204) and `isAgentActor`
//! (base.js:50-53) from the pinned `@mastra/factory` package. No I/O, no clock.
//!
//! Caller contract (validation stays outside this module):
//! - Timestamps are already epoch milliseconds. A malformed JS timestamp is a
//!   caller error: the JS route throws via `assertParsableHistory` on the
//!   filtered items; the Rust caller must reject the same rows before building
//!   `CardInput`. This module never sees unparsable time.
//! - `Window` is half-open `[start_ms, end_ms)`, UTC, pre-clipped by the caller
//!   (`parseMetricsRange`). `compute` enforces the 366-day cap.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::DateTime;
use serde_json::{Value, json};

pub const DAY_MS: i64 = 86_400_000;
pub const MAX_WINDOW_DAYS: i64 = 366;
/// Inclusive `day_start_ms` bounds: years 0000..=9999 (Gregorian, four digits).
const MIN_DAY_START_MS: i64 = -62_167_219_200_000; // 0000-01-01T00:00:00Z
const MAX_DAY_START_MS: i64 = 253_402_214_400_000; // 9999-12-31T00:00:00Z

/// Board-derived meaning of a card's stage (`MetricsPhaseOutcome`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseOutcome {
    Completed,
    Canceled,
    Queued,
    Pipeline,
}

/// Half-open UTC window in epoch milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricsError {
    /// `end_ms <= start_ms`.
    EmptyWindow,
    /// Span exceeds `MAX_WINDOW_DAYS`; `days` is the rounded-up span.
    SpanTooLarge { days: i64 },
    /// A throughput day falls outside years 0000..=9999.
    DateOutOfRange,
}

impl std::fmt::Display for MetricsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyWindow => f.write_str("empty overview window"),
            Self::SpanTooLarge { days } => write!(f, "overview spans {days} days"),
            Self::DateOutOfRange => f.write_str("overview date outside four-digit years"),
        }
    }
}

/// One `stageHistory` row. `stage` borrows from the card; no copies.
#[derive(Clone, Copy, Debug)]
pub struct StageEntry<'a> {
    pub stage: &'a str,
    pub entered_at_ms: i64,
    pub exited_at_ms: Option<i64>,
    /// `exitedBy` actor string; `None` for rows written before exit stamping.
    pub exited_by: Option<&'a str>,
}

/// Borrowed view of one stored card. `B` is the caller's board handle, passed
/// back to `outcome_of` so the caller never clones boards.
#[derive(Clone, Copy, Debug)]
pub struct CardInput<'a, B> {
    pub board: B,
    pub created_at_ms: i64,
    /// `sessions.length > 0` (`hasFactoryRun`). Cards without runs are excluded.
    pub has_factory_run: bool,
    /// `(integrationId, type)` when synced; `None` renders as `"manual"`.
    pub source: Option<(&'a str, &'a str)>,
    pub stage_history: &'a [StageEntry<'a>],
    /// Current `item.stages` names; drive `wipTotal`, independent of the window.
    pub current_stages: &'a [&'a str],
}

/// `base.js` `isAgentActor`: undefined is not an agent; `agent:*` and the rules
/// engine's `factory-tool-result-rule` are.
pub fn is_agent_actor(actor: Option<&str>) -> bool {
    match actor {
        None => false,
        Some(a) => a.starts_with("agent:") || a == "factory-tool-result-rule",
    }
}

/// `utcDayStart`: floor to the UTC day boundary (correct for negative epochs).
#[inline]
pub fn utc_day_start(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS) * DAY_MS
}

#[inline]
fn in_window(t: i64, w: Window) -> bool {
    t >= w.start_ms && t < w.end_ms
}

/// Stage is held at `t` when entered before `t` and not yet exited by `t`.
#[inline]
fn held_at(e: &StageEntry<'_>, t: i64) -> bool {
    e.entered_at_ms < t && e.exited_at_ms.is_none_or(|x| x > t)
}

/// Nearest-rank percentile over a sorted slice; `None` when empty.
fn percentile_nearest_rank(sorted: &[i64], f: f64) -> Option<i64> {
    let rank = ((f * sorted.len() as f64).ceil() as usize).max(1);
    sorted.get(rank - 1).copied()
}

// ---- Output: `to_json` emits the exact Factory Overview API keys ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayCount {
    /// `YYYY-MM-DD`, UTC.
    pub date: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadTime {
    pub median_ms: Option<i64>,
    pub p90_ms: Option<i64>,
    pub samples: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCount {
    pub source: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcomes {
    pub done: u64,
    pub canceled: u64,
    pub reworked: u64,
    pub in_flight: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageCoverage {
    pub stage: String,
    pub passes: u64,
    pub by_agent: u64,
    pub outcomes: Outcomes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryMetrics {
    pub days_covered: u64,
    pub throughput: Vec<DayCount>,
    pub lead_time: LeadTime,
    pub wip_total: u64,
    pub source_mix: Vec<SourceCount>,
    pub agent_coverage: Vec<StageCoverage>,
}

impl FactoryMetrics {
    /// Exact API JSON: camelCase keys, `null` lead-time percentiles when empty.
    pub fn to_json(&self) -> Value {
        json!({
            "daysCovered": self.days_covered,
            "throughput": self.throughput.iter()
                .map(|d| json!({ "date": d.date, "count": d.count }))
                .collect::<Vec<_>>(),
            "leadTime": {
                "medianMs": self.lead_time.median_ms,
                "p90Ms": self.lead_time.p90_ms,
                "samples": self.lead_time.samples,
            },
            "wipTotal": self.wip_total,
            "sourceMix": self.source_mix.iter()
                .map(|s| json!({ "source": s.source, "count": s.count }))
                .collect::<Vec<_>>(),
            "agentCoverage": self.agent_coverage.iter()
                .map(|r| json!({
                    "stage": r.stage,
                    "passes": r.passes,
                    "byAgent": r.by_agent,
                    "outcomes": {
                        "done": r.outcomes.done,
                        "canceled": r.outcomes.canceled,
                        "reworked": r.outcomes.reworked,
                        "inFlight": r.outcomes.in_flight,
                    },
                }))
                .collect::<Vec<_>>(),
        })
    }
}

/// Port of `computeFactoryMetrics`. `outcome_of(&card.board, stage)` is the
/// board-derived phase meaning; `B` is never cloned.
pub fn compute_factory_metrics<'a, B, F>(
    cards: &[CardInput<'a, B>],
    window: Window,
    outcome_of: F,
) -> Result<FactoryMetrics, MetricsError>
where
    F: Fn(&B, &str) -> PhaseOutcome,
{
    if window.end_ms <= window.start_ms {
        return Err(MetricsError::EmptyWindow);
    }
    if window.start_ms < MIN_DAY_START_MS || window.end_ms > MAX_DAY_START_MS + DAY_MS {
        return Err(MetricsError::DateOutOfRange);
    }
    let span_days = (window.end_ms - window.start_ms + DAY_MS - 1) / DAY_MS;
    if span_days > MAX_WINDOW_DAYS {
        return Err(MetricsError::SpanTooLarge { days: span_days });
    }
    let w = window;
    let runs: Vec<&CardInput<'a, B>> = cards.iter().filter(|c| c.has_factory_run).collect();

    // Throughput: day series from max(day(ws), board start) while day < we.
    let board_start = runs
        .iter()
        .map(|c| utc_day_start(c.created_at_ms))
        .min()
        .unwrap_or(utc_day_start(w.start_ms));
    let mut by_day = BTreeMap::<i64, u64>::new();
    let mut day = utc_day_start(w.start_ms).max(board_start);
    while day < w.end_ms {
        by_day.insert(day, 0);
        day += DAY_MS;
    }
    let mut lead_times: Vec<i64> = Vec::new();
    for card in &runs {
        for e in card.stage_history {
            if !in_window(e.entered_at_ms, w)
                || outcome_of(&card.board, e.stage) != PhaseOutcome::Completed
            {
                continue;
            }
            *by_day.entry(utc_day_start(e.entered_at_ms)).or_default() += 1;
            lead_times.push(e.entered_at_ms.saturating_sub(card.created_at_ms).max(0));
        }
    }
    let throughput = by_day
        .into_iter()
        .map(|(day, count)| {
            let date = DateTime::from_timestamp_millis(day)
                .ok_or(MetricsError::DateOutOfRange)?
                .format("%Y-%m-%d")
                .to_string();
            Ok(DayCount { date, count })
        })
        .collect::<Result<Vec<_>, MetricsError>>()?;
    lead_times.sort_unstable();
    let lead_time = LeadTime {
        median_ms: percentile_nearest_rank(&lead_times, 0.5),
        p90_ms: percentile_nearest_rank(&lead_times, 0.9),
        samples: lead_times.len() as u64,
    };

    // Only a factory run currently holding a pipeline phase counts as WIP.
    let wip_total = runs
        .iter()
        .filter(|c| {
            c.current_stages
                .iter()
                .any(|s| outcome_of(&c.board, s) == PhaseOutcome::Pipeline)
        })
        .count() as u64;

    // Source mix: cards created in window; desc by count, stable on first occurrence.
    let mut src_index: HashMap<String, usize> = HashMap::new();
    let mut source_mix: Vec<SourceCount> = Vec::new();
    for card in runs.iter().filter(|c| in_window(c.created_at_ms, w)) {
        let key = match card.source {
            Some((integration, kind)) => format!("{integration}:{kind}"),
            None => "manual".to_owned(),
        };
        match src_index.get(&key) {
            Some(&i) => source_mix[i].count += 1,
            None => {
                src_index.insert(key.clone(), source_mix.len());
                source_mix.push(SourceCount {
                    source: key,
                    count: 1,
                });
            }
        }
    }
    source_mix.sort_by_key(|source| std::cmp::Reverse(source.count));

    let agent_coverage = agent_coverage(&runs, w, &outcome_of);

    Ok(FactoryMetrics {
        days_covered: throughput.len() as u64,
        throughput,
        lead_time,
        wip_total,
        source_mix,
        agent_coverage,
    })
}

fn agent_coverage<'a, B, F>(
    runs: &[&CardInput<'a, B>],
    w: Window,
    outcome_of: &F,
) -> Vec<StageCoverage>
where
    F: Fn(&B, &str) -> PhaseOutcome,
{
    let mut row_index: HashMap<&'a str, usize> = HashMap::new();
    let mut rows: Vec<StageCoverage> = Vec::new();
    for card in runs {
        let h = card.stage_history;
        // rework[i]: a later entry j > i of the same stage was entered before window end.
        let mut rework = vec![false; h.len()];
        let mut later: HashSet<&str> = HashSet::new();
        for i in (0..h.len()).rev() {
            rework[i] = later.contains(&h[i].stage);
            if h[i].entered_at_ms < w.end_ms {
                later.insert(h[i].stage);
            }
        }
        let mut visited: HashSet<&str> = HashSet::new();
        // Lazily-computed: stages held at window end, for this card.
        let mut held: Option<(bool, bool)> = None; // (any completed, any canceled)
        for i in 0..h.len() {
            let e = &h[i];
            if outcome_of(&card.board, e.stage) != PhaseOutcome::Pipeline {
                continue;
            }
            if !visited.insert(e.stage) {
                continue;
            }
            let Some(exit) = e.exited_at_ms else { continue };
            if !in_window(exit, w) {
                continue;
            }
            let idx = *row_index.entry(e.stage).or_insert_with(|| {
                rows.push(StageCoverage {
                    stage: e.stage.to_owned(),
                    passes: 0,
                    by_agent: 0,
                    outcomes: Outcomes {
                        done: 0,
                        canceled: 0,
                        reworked: 0,
                        in_flight: 0,
                    },
                });
                rows.len() - 1
            });
            rows[idx].passes += 1;
            if !is_agent_actor(e.exited_by) {
                continue;
            }
            rows[idx].by_agent += 1;
            if rework[i] {
                rows[idx].outcomes.reworked += 1;
                continue;
            }
            let (any_done, any_canceled) = *held.get_or_insert_with(|| {
                let mut done = false;
                let mut canceled = false;
                for x in h.iter().filter(|x| held_at(x, w.end_ms)) {
                    match outcome_of(&card.board, x.stage) {
                        PhaseOutcome::Completed => done = true,
                        PhaseOutcome::Canceled => canceled = true,
                        _ => {}
                    }
                }
                (done, canceled)
            });
            if any_done {
                rows[idx].outcomes.done += 1;
            } else if any_canceled {
                rows[idx].outcomes.canceled += 1;
            } else {
                rows[idx].outcomes.in_flight += 1;
            }
        }
    }
    rows
}
