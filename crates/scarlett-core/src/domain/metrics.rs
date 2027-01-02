use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::DateTime;
use serde_json::{Value, json};

pub const DAY_MS: i64 = 86_400_000;
pub const MAX_WINDOW_DAYS: i64 = 366;
const MIN_DAY_START_MS: i64 = -62_167_219_200_000;
const MAX_DAY_START_MS: i64 = 253_402_214_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseOutcome {
    Completed,
    Canceled,
    Queued,
    Pipeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricsError {
    EmptyWindow,
    SpanTooLarge { days: i64 },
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

#[derive(Clone, Copy, Debug)]
pub struct StageEntry<'a> {
    pub stage: &'a str,
    pub entered_at_ms: i64,
    pub exited_at_ms: Option<i64>,
    pub exited_by: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub struct CardInput<'a, B> {
    pub board: B,
    pub created_at_ms: i64,
    pub requested_at_ms: i64,
    pub has_factory_run: bool,
    pub source: Option<(&'a str, &'a str)>,
    pub stage_history: &'a [StageEntry<'a>],
    pub current_stages: &'a [&'a str],
}

pub fn is_agent_actor(actor: Option<&str>) -> bool {
    match actor {
        None => false,
        Some(a) => a.starts_with("agent:") || a == "factory-tool-result-rule",
    }
}

#[inline]
pub fn utc_day_start(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS) * DAY_MS
}

#[inline]
fn in_window(t: i64, w: Window) -> bool {
    t >= w.start_ms && t < w.end_ms
}

#[inline]
fn held_at(e: &StageEntry<'_>, t: i64) -> bool {
    e.entered_at_ms < t && e.exited_at_ms.is_none_or(|x| x > t)
}

fn percentile_nearest_rank(sorted: &[i64], f: f64) -> Option<i64> {
    let rank = ((f * sorted.len() as f64).ceil() as usize).max(1);
    sorted.get(rank - 1).copied()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayCount {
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

use crate::operations::OutcomeCounts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageCoverage {
    pub stage: String,
    pub passes: u64,
    pub by_agent: u64,
    pub outcomes: OutcomeCounts,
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
                    "outcomes": r.outcomes,
                }))
                .collect::<Vec<_>>(),
        })
    }
}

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
    let by_day = day_buckets(&runs, w, &outcome_of);
    let mut lead_times = Vec::new();
    for card in cards {
        let first_delivery = card
            .stage_history
            .iter()
            .filter(|entry| {
                entry.entered_at_ms >= card.requested_at_ms
                    && outcome_of(&card.board, entry.stage) == PhaseOutcome::Completed
            })
            .map(|entry| entry.entered_at_ms)
            .min();
        if let Some(delivered_at) = first_delivery.filter(|&time| in_window(time, w)) {
            lead_times.push(delivered_at.saturating_sub(card.requested_at_ms));
        }
    }
    let throughput = by_day
        .into_iter()
        .map(|(day, count)| {
            let date = match DateTime::from_timestamp_millis(day) {
                Some(datetime) => datetime.format("%Y-%m-%d").to_string(),
                None => return Err(MetricsError::DateOutOfRange),
            };
            Ok(DayCount { date, count })
        })
        .collect::<Result<Vec<_>, MetricsError>>()?;
    let lead_time = lead_time_summary(&mut lead_times);
    let wip_total = runs
        .iter()
        .filter(|c| {
            c.current_stages
                .iter()
                .any(|s| outcome_of(&c.board, s) == PhaseOutcome::Pipeline)
        })
        .count();
    let wip_total = match u64::try_from(wip_total) {
        Ok(total) => total,
        Err(_) => u64::MAX,
    };
    let source_mix = source_mix(&runs, w);
    let agent_coverage = agent_coverage(&runs, w, &outcome_of);
    let days_covered = match u64::try_from(throughput.len()) {
        Ok(days) => days,
        Err(_) => u64::MAX,
    };

    Ok(FactoryMetrics {
        days_covered,
        throughput,
        lead_time,
        wip_total,
        source_mix,
        agent_coverage,
    })
}

fn day_buckets<'a, B, F>(
    runs: &[&CardInput<'a, B>],
    w: Window,
    outcome_of: &F,
) -> BTreeMap<i64, u64>
where
    F: Fn(&B, &str) -> PhaseOutcome,
{
    let board_start = match runs.iter().map(|c| utc_day_start(c.created_at_ms)).min() {
        Some(start) => start,
        None => utc_day_start(w.start_ms),
    };
    let mut by_day = BTreeMap::<i64, u64>::new();
    let mut day = utc_day_start(w.start_ms).max(board_start);
    for _ in 0..=MAX_WINDOW_DAYS {
        if day >= w.end_ms {
            break;
        }
        by_day.insert(day, 0);
        day += DAY_MS;
    }
    for card in runs {
        for e in card.stage_history {
            if !in_window(e.entered_at_ms, w)
                || outcome_of(&card.board, e.stage) != PhaseOutcome::Completed
            {
                continue;
            }
            *by_day.entry(utc_day_start(e.entered_at_ms)).or_default() += 1;
        }
    }
    by_day
}

fn lead_time_summary(lead_times: &mut [i64]) -> LeadTime {
    lead_times.sort_unstable();
    LeadTime {
        median_ms: percentile_nearest_rank(lead_times, 0.5),
        p90_ms: percentile_nearest_rank(lead_times, 0.9),
        samples: match u64::try_from(lead_times.len()) {
            Ok(samples) => samples,
            Err(_) => u64::MAX,
        },
    }
}

fn source_mix<'a, B>(runs: &[&CardInput<'a, B>], w: Window) -> Vec<SourceCount> {
    let mut src_index: HashMap<String, usize> = HashMap::new();
    let mut source_mix: Vec<SourceCount> = Vec::new();
    for card in runs.iter().filter(|c| in_window(c.created_at_ms, w)) {
        let key = match card.source {
            Some((integration, kind)) => format!("{integration}:{kind}"),
            None => "manual".to_owned(),
        };
        match src_index.get(&key) {
            Some(&i) => {
                if let Some(source) = source_mix.get_mut(i) {
                    source.count += 1;
                }
            }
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
    source_mix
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
        card_coverage(card, w, outcome_of, &mut row_index, &mut rows);
    }
    rows
}

fn rework_flags<'a, B>(card: &CardInput<'a, B>, w: Window) -> Vec<bool> {
    let h = card.stage_history;
    let mut rework = vec![false; h.len()];
    let mut later: HashSet<&str> = HashSet::new();
    for (i, e) in h.iter().enumerate().rev() {
        if let Some(flag) = rework.get_mut(i) {
            *flag = later.contains(&e.stage);
        }
        if e.entered_at_ms < w.end_ms {
            later.insert(e.stage);
        }
    }
    rework
}

fn card_coverage<'a, B, F>(
    card: &CardInput<'a, B>,
    w: Window,
    outcome_of: &F,
    row_index: &mut HashMap<&'a str, usize>,
    rows: &mut Vec<StageCoverage>,
) where
    F: Fn(&B, &str) -> PhaseOutcome,
{
    let h = card.stage_history;
    let rework = rework_flags(card, w);
    let mut held: Option<(bool, bool)> = None;
    for (i, e) in h.iter().enumerate() {
        if outcome_of(&card.board, e.stage) != PhaseOutcome::Pipeline {
            continue;
        }
        let Some(exit) = e.exited_at_ms else {
            continue;
        };
        if !in_window(exit, w) {
            continue;
        }
        let idx = *row_index.entry(e.stage).or_insert_with(|| {
            rows.push(StageCoverage {
                stage: e.stage.to_owned(),
                passes: 0,
                by_agent: 0,
                outcomes: OutcomeCounts {
                    done: 0,
                    canceled: 0,
                    reworked: 0,
                    in_flight: 0,
                },
            });
            rows.len() - 1
        });
        let Some(row) = rows.get_mut(idx) else {
            continue;
        };
        row.passes += 1;
        if !is_agent_actor(e.exited_by) {
            continue;
        }
        row.by_agent += 1;
        if matches!(rework.get(i), Some(true)) {
            row.outcomes.reworked += 1;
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
            row.outcomes.done += 1;
        } else if any_canceled {
            row.outcomes.canceled += 1;
        } else {
            row.outcomes.in_flight += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CardInput, PhaseOutcome, StageEntry, Window, compute_factory_metrics};
    use serde_json::json;

    #[test]
    fn lead_time_counts_first_delivery_once_even_after_reentry() {
        let history = [
            StageEntry {
                stage: "done",
                entered_at_ms: 150,
                exited_at_ms: Some(160),
                exited_by: None,
            },
            StageEntry {
                stage: "done",
                entered_at_ms: 100,
                exited_at_ms: Some(110),
                exited_by: None,
            },
        ];
        let card = CardInput {
            board: (),
            created_at_ms: 0,
            requested_at_ms: 20,
            has_factory_run: false,
            source: None,
            stage_history: &history,
            current_stages: &[],
        };
        let outcome = |_: &(), stage: &str| {
            if stage == "done" {
                PhaseOutcome::Completed
            } else {
                PhaseOutcome::Pipeline
            }
        };
        let metrics = compute_factory_metrics(&[card], Window { start_ms: 0, end_ms: 200 }, outcome).unwrap();
        assert_eq!(metrics.to_json()["leadTime"], json!({"samples": 1, "medianMs": 80, "p90Ms": 80}));
        let later = compute_factory_metrics(&[card], Window { start_ms: 120, end_ms: 200 }, outcome).unwrap();
        assert_eq!(later.to_json()["leadTime"], json!({"samples": 0, "medianMs": null, "p90Ms": null}));
    }

    #[test]
    fn stage_coverage_counts_each_reentry_without_counting_a_card_twice() {
        let history = [
            StageEntry {
                stage: "planning",
                entered_at_ms: 100,
                exited_at_ms: Some(120),
                exited_by: Some("agent:planner"),
            },
            StageEntry {
                stage: "planning",
                entered_at_ms: 130,
                exited_at_ms: Some(150),
                exited_by: Some("agent:planner"),
            },
            StageEntry {
                stage: "done",
                entered_at_ms: 160,
                exited_at_ms: None,
                exited_by: None,
            },
        ];
        let current_stages = ["done"];
        let card = CardInput {
            board: (),
            created_at_ms: 10,
            requested_at_ms: 10,
            has_factory_run: true,
            source: Some(("tracker", "issue")),
            stage_history: &history,
            current_stages: &current_stages,
        };

        let metrics = compute_factory_metrics(
            &[card],
            Window {
                start_ms: 0,
                end_ms: 200,
            },
            |_, stage| {
                if stage == "done" {
                    PhaseOutcome::Completed
                } else {
                    PhaseOutcome::Pipeline
                }
            },
        )
        .unwrap();

        assert_eq!(
            metrics.to_json()["agentCoverage"],
            json!([{
                "stage": "planning",
                "passes": 2,
                "byAgent": 2,
                "outcomes": {
                    "done": 1,
                    "canceled": 0,
                    "reworked": 1,
                    "inFlight": 0,
                },
            }])
        );
        assert_eq!(
            metrics.to_json()["sourceMix"],
            json!([{
                "source": "tracker:issue",
                "count": 1,
            }])
        );
    }

    #[test]
    fn stage_coverage_applies_the_date_window_to_each_reentry() {
        let history = [
            StageEntry {
                stage: "planning",
                entered_at_ms: 10,
                exited_at_ms: Some(90),
                exited_by: Some("agent:planner"),
            },
            StageEntry {
                stage: "planning",
                entered_at_ms: 110,
                exited_at_ms: Some(150),
                exited_by: Some("agent:planner"),
            },
            StageEntry {
                stage: "planning",
                entered_at_ms: 210,
                exited_at_ms: Some(220),
                exited_by: Some("agent:planner"),
            },
        ];
        let card = CardInput {
            board: (),
            created_at_ms: 10,
            requested_at_ms: 10,
            has_factory_run: true,
            source: None,
            stage_history: &history,
            current_stages: &[],
        };

        let metrics = compute_factory_metrics(
            &[card],
            Window {
                start_ms: 100,
                end_ms: 200,
            },
            |_, _| PhaseOutcome::Pipeline,
        )
        .unwrap();

        assert_eq!(
            metrics.to_json()["agentCoverage"],
            json!([{
                "stage": "planning",
                "passes": 1,
                "byAgent": 1,
                "outcomes": {
                    "done": 0,
                    "canceled": 0,
                    "reworked": 0,
                    "inFlight": 1,
                },
            }])
        );
    }
}
