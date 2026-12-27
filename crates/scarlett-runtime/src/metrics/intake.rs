use indexmap::IndexMap;

use crate::metrics::metrics::{Collector, FactoryMetrics, Sink, labels};

const GROUP: &str = "intake";
const EVENTS: &str = "scarlett_factory_intake_events_total";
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

impl IntakeSweeps {
    pub fn new() -> Self {
        Self::default()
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
