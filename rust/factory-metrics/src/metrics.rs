//! Port of `dist/metrics/metrics.js`: the in-process counter/timing aggregator.

use std::collections::BTreeMap;

use indexmap::IndexMap;

use crate::config::{MetricsConfig, Service};

/// Label set. The original passes plain string-valued objects.
pub type Labels = BTreeMap<String, String>;

/// Timing samples kept per series before reservoir sampling starts.
pub const MAX_SAMPLES: usize = 1_000;

/// One record handed to the metrics target.
#[derive(Clone, Debug, PartialEq)]
pub struct Emitted {
    pub name: String,
    pub value: f64,
    pub labels: Labels,
}

/// Builds a label set from pairs.
pub fn labels(pairs: &[(&str, &str)]) -> Labels {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// Something sampled once per tick (the original's `collector.collect(sink)`).
pub trait Collector {
    /// Emits this collector's records. An error is reported in [`TickReport`] and the tick
    /// continues with the other collectors.
    fn collect(&mut self, now_ms: f64, sink: &mut Sink<'_>) -> Result<(), String>;
}

/// Record sink for one tick. Applies the per-tick budget: non-finite values are skipped,
/// records past the budget are counted as dropped.
pub struct Sink<'a> {
    budget: f64,
    used: f64,
    dropped: f64,
    service: &'a str,
    out: &'a mut Vec<Emitted>,
}

impl Sink<'_> {
    pub fn emit(&mut self, name: &str, value: f64, labels: &Labels) {
        if !value.is_finite() {
            return;
        }
        if self.used >= self.budget {
            self.dropped += 1.0;
            return;
        }
        self.used += 1.0;
        let mut record_labels = labels.clone();
        record_labels.insert("service".to_owned(), self.service.to_owned());
        self.out.push(Emitted {
            name: name.to_owned(),
            value,
            labels: record_labels,
        });
    }
}

/// What one tick produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickReport {
    pub emitted: Vec<Emitted>,
    /// Errors from collectors that failed this tick; the original logs these as warnings.
    pub collector_failures: Vec<String>,
}

struct Counter {
    name: String,
    labels: Labels,
    value: f64,
    keep: bool,
}

struct Observation {
    name: String,
    labels: Labels,
    count: f64,
    sum: f64,
    max: f64,
    samples: Vec<f64>,
}

/// Factory's metrics. Counts and timings are aggregated in-process and emitted once per
/// tick, so a burst of events costs one record per series, not one per event.
///
/// `random` supplies the reservoir sampler's draws in `[0, 1)`. The original uses
/// `Math.random`; callers pass a source, and tests pass a fixed one.
pub struct FactoryMetrics {
    config: Option<MetricsConfig>,
    service: Service,
    counters: IndexMap<String, Counter>,
    observations: IndexMap<String, Observation>,
    credit: f64,
    random: Box<dyn FnMut() -> f64>,
}

/// Series identity exactly as the original builds it, including its collisions.
pub fn series_key(name: &str, labels: &Labels) -> String {
    let mut key = String::from(name);
    key.push('\u{0}');
    for (index, (label, value)) in labels.iter().enumerate() {
        if index > 0 {
            key.push(',');
        }
        key.push_str(label);
        key.push('=');
        key.push_str(value);
    }
    key
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[(sorted.len() - 1).min(rank.saturating_sub(1))]
}

impl FactoryMetrics {
    pub fn new(
        config: Option<MetricsConfig>,
        service: Service,
        random: Box<dyn FnMut() -> f64>,
    ) -> Self {
        Self {
            config,
            service,
            counters: IndexMap::new(),
            observations: IndexMap::new(),
            credit: 0.0,
            random,
        }
    }

    pub fn service(&self) -> Service {
        self.service
    }

    /// The tick interval, or 0 when metrics are off.
    pub fn interval_ms(&self) -> f64 {
        self.config
            .as_ref()
            .map_or(0.0, |config| config.interval_ms)
    }

    pub fn enabled(&self, group: &str) -> bool {
        self.config
            .as_ref()
            .is_some_and(|config| config.groups.contains(group))
    }

    /// Adds `value` to a counter series, emitted once per tick.
    pub fn count(&mut self, group: &str, name: &str, labels: &Labels, value: f64) {
        if !self.enabled(group) || !value.is_finite() {
            return;
        }
        let key = series_key(name, labels);
        match self.counters.get_mut(&key) {
            Some(counter) => counter.value += value,
            None => {
                self.counters.insert(
                    key,
                    Counter {
                        name: name.to_owned(),
                        labels: labels.clone(),
                        value,
                        keep: false,
                    },
                );
            }
        }
    }

    /// Emits this counter series every tick, as 0 when nothing happened.
    pub fn keep_counter(&mut self, group: &str, name: &str, labels: &Labels) {
        if !self.enabled(group) {
            return;
        }
        let key = series_key(name, labels);
        match self.counters.get_mut(&key) {
            Some(counter) => counter.keep = true,
            None => {
                self.counters.insert(
                    key,
                    Counter {
                        name: name.to_owned(),
                        labels: labels.clone(),
                        value: 0.0,
                        keep: true,
                    },
                );
            }
        }
    }

    /// Records a timing, emitted per tick as `_count`, `avg`, `p95` and `max`.
    pub fn observe(&mut self, group: &str, name: &str, value: f64, labels: &Labels) {
        if !self.enabled(group) || !value.is_finite() {
            return;
        }
        let key = series_key(name, labels);
        let observation = self.observations.entry(key).or_insert_with(|| Observation {
            name: name.to_owned(),
            labels: labels.clone(),
            count: 0.0,
            sum: 0.0,
            max: f64::NEG_INFINITY,
            samples: Vec::new(),
        });
        observation.count += 1.0;
        observation.sum += value;
        observation.max = observation.max.max(value);
        if observation.samples.len() < MAX_SAMPLES {
            observation.samples.push(value);
        } else {
            let slot = ((self.random)() * observation.count).floor();
            if slot < MAX_SAMPLES as f64 {
                observation.samples[slot as usize] = value;
            }
        }
    }

    /// Emits the aggregated counters and timings, then samples the collectors. A no-op
    /// when metrics are off.
    pub fn tick(&mut self, now_ms: f64, collectors: &mut [&mut dyn Collector]) -> TickReport {
        let Some(config) = &self.config else {
            return TickReport::default();
        };
        let per_tick = config.max_per_minute * config.interval_ms / 60_000.0;
        self.credit = (self.credit + per_tick).min(per_tick.max(1.0));
        let available = self.credit.floor();
        let budget = if available > 1.0 {
            available - 1.0
        } else {
            available
        };

        let mut emitted = Vec::new();
        let mut sink = Sink {
            budget,
            used: 0.0,
            dropped: 0.0,
            service: self.service.as_str(),
            out: &mut emitted,
        };
        self.counters.retain(|_, counter| {
            sink.emit(&counter.name, counter.value, &counter.labels);
            if counter.keep {
                counter.value = 0.0;
                true
            } else {
                false
            }
        });
        for observation in self.observations.values_mut() {
            observation.samples.sort_by(f64::total_cmp);
            let samples = &observation.samples;
            let labels = &observation.labels;
            sink.emit(
                &format!("{}_count", observation.name),
                observation.count,
                labels,
            );
            let avg = observation.sum / observation.count;
            sink.emit(&observation.name, avg, &with_stat(labels, "avg"));
            sink.emit(
                &observation.name,
                percentile(samples, 0.95),
                &with_stat(labels, "p95"),
            );
            sink.emit(
                &observation.name,
                observation.max,
                &with_stat(labels, "max"),
            );
        }
        self.observations.clear();

        let mut failures = Vec::new();
        for collector in collectors.iter_mut() {
            if let Err(error) = collector.collect(now_ms, &mut sink) {
                failures.push(error);
            }
        }
        if sink.dropped > 0.0 && sink.used < available {
            sink.used += 1.0;
            let dropped = sink.dropped;
            sink.out.push(Emitted {
                name: "mastra_factory_metrics_dropped_total".to_owned(),
                value: dropped,
                labels: BTreeMap::from([("service".to_owned(), self.service.as_str().to_owned())]),
            });
        }
        let used = sink.used;
        self.credit -= used;
        TickReport {
            emitted,
            collector_failures: failures,
        }
    }
}

fn with_stat(labels: &Labels, stat: &str) -> Labels {
    let mut labelled = labels.clone();
    labelled.insert("stat".to_owned(), stat.to_owned());
    labelled
}
