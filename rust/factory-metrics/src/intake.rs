//! Port of `dist/metrics/intake.js`: inbound event counts and reconcile sweep health.

use indexmap::IndexMap;

use crate::metrics::{Collector, FactoryMetrics, Sink, labels};

const GROUP: &str = "intake";
const EVENTS: &str = "mastra_factory_intake_events_total";
const REPLAYED: &str = "mastra_factory_intake_replayed_total";
const SWEEP_FAILURES: &str = "mastra_factory_intake_sweep_failures_total";
const SWEEP_AGE: &str = "mastra_factory_intake_last_sweep_age_ms";

/// Records one inbound event by how it ended (`committed`, `replayed`, `ignored`, `missing`,
/// `error`).
pub fn record_intake_event(metrics: &mut FactoryMetrics, source: &str, outcome: &str) {
    metrics.count(
        GROUP,
        EVENTS,
        &labels(&[("source", source), ("outcome", outcome)]),
        1.0,
    );
}

/// Keeps the `committed` and `error` event series for `source` emitted every tick, as 0
/// when quiet.
pub fn keep_intake_source(metrics: &mut FactoryMetrics, source: &str) {
    for outcome in ["committed", "error"] {
        metrics.keep_counter(
            GROUP,
            EVENTS,
            &labels(&[("source", source), ("outcome", outcome)]),
        );
    }
}

/// Outcome of one reconcile sweep. `replayed` counts changes the sweep found that live
/// events never delivered: each one is a missed webhook.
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

/// Last-clean-sweep timestamps per `(source, kind)`. Owned by the caller: the original keeps
/// this in module state.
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

    /// Records one finished sweep at `now_ms`.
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

    /// The worker for `source`/`kind` started sweeping. The age counts from here until the
    /// first clean sweep.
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
    /// Emits the age of each source's last clean sweep, per kind.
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
