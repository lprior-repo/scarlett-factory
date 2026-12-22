use indexmap::IndexMap;

use crate::metrics::metrics::{Collector, FactoryMetrics, Sink, labels};

const GROUP: &str = "intake";
const EVENTS: &str = "scarlett_factory_intake_events_total";
const REPLAYED: &str = "scarlett_factory_intake_replayed_total";
const SWEEP_FAILURES: &str = "scarlett_factory_intake_sweep_failures_total";
const SWEEP_AGE: &str = "scarlett_factory_intake_last_sweep_age_ms";

pub fn record_intake_event(metrics: &mut FactoryMetrics, source: &str, outcome: &str) {
    metrics.count(
        GROUP,
        EVENTS,
        &labels(&[("source", source), ("outcome", outcome)]),
        1.0,
    );
}

pub fn keep_intake_source(metrics: &mut FactoryMetrics, source: &str) {
    for outcome in ["committed", "error"] {
        metrics.keep_counter(
            GROUP,
            EVENTS,
            &labels(&[("source", source), ("outcome", outcome)]),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepResult {
    pub ok: bool,
    pub replayed: f64,
}

#[derive(Clone, Debug)]
struct SweepAge {
    source: String,
    kind: String,
    at_ms: f64,
}

#[derive(Debug, Default)]
pub struct IntakeSweeps {
    last_sweep_at: IndexMap<String, SweepAge>,
}

fn sweep_key(source: &str, kind: &str) -> String {
    format!("{source}:{kind}")
}

impl IntakeSweeps {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_reconcile_sweep(
        &mut self,
        metrics: &mut FactoryMetrics,
        source: &str,
        kind: &str,
        result: SweepResult,
        now_ms: f64,
    ) {
        if !metrics.enabled(GROUP) {
            return;
        }
        let series = labels(&[("source", source), ("kind", kind)]);
        if result.replayed > 0.0 {
            metrics.count(GROUP, REPLAYED, &series, result.replayed);
        }
        if result.ok {
            self.last_sweep_at.insert(
                sweep_key(source, kind),
                SweepAge {
                    source: source.to_owned(),
                    kind: kind.to_owned(),
                    at_ms: now_ms,
                },
            );
        } else {
            metrics.count(GROUP, SWEEP_FAILURES, &series, 1.0);
        }
    }

    pub fn record_sweep_worker_started(
        &mut self,
        metrics: &mut FactoryMetrics,
        source: &str,
        kind: &str,
        now_ms: f64,
    ) {
        if !metrics.enabled(GROUP) {
            return;
        }
        metrics.keep_counter(
            GROUP,
            SWEEP_FAILURES,
            &labels(&[("source", source), ("kind", kind)]),
        );
        let key = sweep_key(source, kind);
        if !self.last_sweep_at.contains_key(&key) {
            self.last_sweep_at.insert(
                key,
                SweepAge {
                    source: source.to_owned(),
                    kind: kind.to_owned(),
                    at_ms: now_ms,
                },
            );
        }
    }
}

impl Collector for IntakeSweeps {
    fn collect(&mut self, now_ms: f64, sink: &mut Sink<'_>) -> Result<(), String> {
        for age in self.last_sweep_at.values() {
            sink.emit(
                SWEEP_AGE,
                now_ms - age.at_ms,
                &labels(&[("source", &age.source), ("kind", &age.kind)]),
            );
        }
        Ok(())
    }
}
