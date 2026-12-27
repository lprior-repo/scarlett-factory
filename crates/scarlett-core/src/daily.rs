use std::collections::BTreeMap;

pub use chrono::NaiveDate;
use chrono::{DateTime, Days, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};

/// Days a measure needs before its normal range means anything.
pub const SAMPLES: usize = 20;
/// Turns the mean day-to-day change into three standard deviations.
const LIMIT_FACTOR: f64 = 2.66;
const REPORT_TIME: NaiveTime = match NaiveTime::from_hms_opt(8, 0, 0) {
    Some(time) => time,
    None => NaiveTime::MIN,
};

/// When the report of `date` is due: 8:00 that day in the reader's time zone.
pub fn due<Z: TimeZone>(date: NaiveDate, zone: &Z) -> DateTime<Utc> {
    let local = date.and_time(REPORT_TIME);
    zone.from_local_datetime(&local)
        .earliest()
        .map_or_else(|| local.and_utc(), |time| time.with_timezone(&Utc))
}

/// The newest date whose report is due.
pub fn latest<Z: TimeZone>(now: DateTime<Utc>, zone: &Z) -> NaiveDate {
    let today = now.with_timezone(zone).date_naive();
    if due(today, zone) <= now {
        today
    } else {
        before(today, 1)
    }
}

pub fn before(date: NaiveDate, days: u64) -> NaiveDate {
    date.checked_sub_days(Days::new(days))
        .unwrap_or(NaiveDate::MIN)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Signal {
    /// The day has no value to judge.
    NoValue,
    /// Fewer than [`SAMPLES`] earlier days have a value.
    Learning {
        days: usize,
    },
    Normal {
        low: f64,
        high: f64,
    },
    Unusual {
        low: f64,
        high: f64,
    },
}

/// One number of the day, with the day before and its normal range.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Measure {
    pub value: Option<f64>,
    pub previous: Option<f64>,
    pub signal: Signal,
}

impl Measure {
    /// `days` runs from the oldest day to the reported one.
    pub fn of(days: &[Option<f64>]) -> Self {
        let (value, earlier) = days
            .split_last()
            .map_or((None, days), |(last, earlier)| (*last, earlier));
        Self {
            value,
            previous: earlier.last().copied().flatten(),
            signal: value.map_or(Signal::NoValue, |value| signal(value, earlier)),
        }
    }
}

fn signal(value: f64, earlier: &[Option<f64>]) -> Signal {
    let mut samples: Vec<f64> = earlier
        .iter()
        .rev()
        .filter_map(|day| *day)
        .take(SAMPLES)
        .collect();
    if samples.len() < SAMPLES {
        return Signal::Learning {
            days: samples.len(),
        };
    }
    samples.reverse();
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let moves = samples.windows(2).filter_map(|pair| match pair {
        [a, b] => Some((b - a).abs()),
        _ => None,
    });
    let reach = LIMIT_FACTOR * moves.sum::<f64>() / (samples.len() - 1) as f64;
    // Nothing the report counts can be negative.
    let (low, high) = ((mean - reach).max(0.0), mean + reach);
    if value < low || value > high {
        Signal::Unusual { low, high }
    } else {
        Signal::Normal { low, high }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyGoal {
    pub id: String,
    pub title: String,
    pub target_percent: f64,
    pub current_percent: Option<f64>,
    pub previous_percent: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Station {
    pub phase: String,
    pub cards: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyBoard {
    pub board: String,
    pub completed: Measure,
    pub completed_by_kind: BTreeMap<String, u32>,
    pub flow_time_p50_ms: Measure,
    pub efficiency_percent: Measure,
    /// Cards in each phase at the end of the day, without empty phases.
    pub load: Vec<Station>,
    pub biggest_wait: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyReport {
    pub date: NaiveDate,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub earlier: Option<NaiveDate>,
    pub later: Option<NaiveDate>,
    pub goals: Vec<DailyGoal>,
    /// Cards that reached their first verified publish.
    pub published: Measure,
    pub runs_started: Measure,
    /// Of the runs that ended that day, the share that completed.
    pub run_success_percent: Measure,
    pub runs_ended: u32,
    pub tokens: Measure,
    /// Ended runs that recorded their tokens; the others are not in the sum.
    pub runs_with_tokens: u32,
    pub cost_usd: Measure,
    pub runs_with_cost: u32,
    /// Failed runs by cause; `None` holds those without a recorded cause.
    pub failures: Vec<Failure>,
    pub boards: Vec<DailyBoard>,
    #[serde(default)]
    pub weeks: Vec<Week>,
    #[serde(default)]
    pub review_replay: ReviewReplay,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReplay {
    pub cards: i64,
    pub priced: i64,
    pub cost_usd: Option<f64>,
    pub returned: i64,
}

impl ReviewReplay {
    pub const MIN_CARDS: i64 = 5;

    pub fn keep_review(&self) -> bool {
        self.cards >= Self::MIN_CARDS && self.returned > 0
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Week {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub partial: bool,
    pub waits: Vec<crate::flow::weekly::Wait>,
    pub excluded_cards: usize,
    pub failures: Vec<Failure>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Failure {
    pub class: Option<String>,
    pub runs: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap_or_default()
    }

    #[test]
    fn a_report_is_due_at_eight_local_and_not_a_moment_earlier() {
        let Some(zone) = FixedOffset::west_opt(6 * 3600) else {
            unreachable!("six hours is a valid offset")
        };
        let day = |text: &str| latest(at(text), &zone).to_string();
        assert_eq!(day("2026-12-23T13:59:59Z"), "2026-12-22");
        assert_eq!(day("2026-12-23T14:00:00Z"), "2026-12-23");
        assert_eq!(day("2026-12-24T05:00:00Z"), "2026-12-23");
    }

    #[test]
    fn nineteen_days_are_not_enough_to_call_a_value_unusual() {
        let mut days = vec![Some(10.0); 19];
        days.push(Some(500.0));
        assert_eq!(Measure::of(&days).signal, Signal::Learning { days: 19 });
        days.insert(0, Some(10.0));
        assert!(matches!(Measure::of(&days).signal, Signal::Unusual { .. }));
    }

    #[test]
    fn limits_follow_the_day_to_day_change_and_skip_days_without_a_value() {
        // Mean 11, mean change 2: limits 11 +/- 5.32.
        let mut days: Vec<Option<f64>> = (0..20)
            .flat_map(|n| [None, Some(if n % 2 == 0 { 10.0 } else { 12.0 })])
            .collect();
        days.push(Some(16.3));
        let normal = Measure::of(&days);
        assert!(matches!(normal.signal, Signal::Normal { low, high }
                if (low - 5.68).abs() < 1e-9 && (high - 16.32).abs() < 1e-9));
        assert_eq!(normal.previous, Some(12.0));
        for value in [16.4, 5.6] {
            days.pop();
            days.push(Some(value));
            assert!(matches!(Measure::of(&days).signal, Signal::Unusual { .. }));
        }
    }

    #[test]
    fn a_day_without_a_value_is_not_a_zero() {
        let measure = Measure::of(&[Some(3.0), None]);
        assert_eq!(
            (measure.value, measure.previous, measure.signal),
            (None, Some(3.0), Signal::NoValue)
        );
        assert_eq!(Measure::of(&[]).signal, Signal::NoValue);
    }
}
