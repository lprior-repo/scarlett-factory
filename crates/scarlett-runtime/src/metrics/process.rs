use std::cmp::Ordering;
use std::fmt::{Debug, Formatter};

use crate::metrics::metrics::{Collector, Labels, Sink, labels};

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuSnapshot {
    user_us: f64,
    system_us: f64,
}

impl CpuSnapshot {
    pub const fn new(user_us: f64, system_us: f64) -> Self {
        Self { user_us, system_us }
    }

    pub const fn components_us(self) -> (f64, f64) {
        (self.user_us, self.system_us)
    }
}
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuUsageDelta {
    user_us: f64,
    system_us: f64,
}

impl CpuUsageDelta {
    pub const fn new(user_us: f64, system_us: f64) -> Self {
        Self { user_us, system_us }
    }
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuLimitInput {
    parallelism_cores: f64,
    quota: Option<f64>,
    period: Option<f64>,
}

impl CpuLimitInput {
    pub const fn new(parallelism_cores: f64, quota: Option<f64>, period: Option<f64>) -> Self {
        Self {
            parallelism_cores,
            quota,
            period,
        }
    }
}

pub fn cpu_limit_cores(input: CpuLimitInput) -> f64 {
    match (input.quota, input.period) {
        (Some(quota), Some(period)) if quota > 0.0 && period > 0.0 => {
            js_min(quota / period, input.parallelism_cores)
        }
        _ => input.parallelism_cores,
    }
}

fn js_min(left: f64, right: f64) -> f64 {
    match left.partial_cmp(&right) {
        Some(Ordering::Less) => left,
        Some(Ordering::Equal | Ordering::Greater) => right,
        None => f64::NAN,
    }
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessBaseline {
    at_ms: f64,
    cpu: CpuSnapshot,
}

impl ProcessBaseline {
    pub const fn new(at_ms: f64, cpu: CpuSnapshot) -> Self {
        Self { at_ms, cpu }
    }
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EventLoopSnapshot {
    count: f64,
    mean_ns: f64,
    p95_ns: f64,
    max_ns: f64,
    utilization: f64,
}

impl EventLoopSnapshot {
    pub const fn new(count: f64, mean_ns: f64, p95_ns: f64, max_ns: f64, utilization: f64) -> Self {
        Self {
            count,
            mean_ns,
            p95_ns,
            max_ns,
            utilization,
        }
    }
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemorySnapshot {
    rss_bytes: f64,
    heap_used_bytes: f64,
    heap_limit_bytes: f64,
}

impl MemorySnapshot {
    pub const fn new(rss_bytes: f64, heap_used_bytes: f64, heap_limit_bytes: f64) -> Self {
        Self {
            rss_bytes,
            heap_used_bytes,
            heap_limit_bytes,
        }
    }
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessSnapshot {
    at_ms: f64,
    cpu_delta: CpuUsageDelta,
    cpu_baseline: CpuSnapshot,
    uptime_seconds: f64,
    memory: MemorySnapshot,
    event_loop: EventLoopSnapshot,
}

impl ProcessSnapshot {
    pub const fn new(
        at_ms: f64,
        cpu_delta: CpuUsageDelta,
        cpu_baseline: CpuSnapshot,
        uptime_seconds: f64,
        memory: MemorySnapshot,
        event_loop: EventLoopSnapshot,
    ) -> Self {
        Self {
            at_ms,
            cpu_delta,
            cpu_baseline,
            uptime_seconds,
            memory,
            event_loop,
        }
    }
}

pub trait ProcessSource {
    fn sample(&mut self, cpu_baseline: CpuSnapshot) -> Result<ProcessSnapshot, String>;
}

#[non_exhaustive]
pub struct ProcessCollector<S> {
    source: S,
    baseline: ProcessBaseline,
    cpu_limit_cores: f64,
}

impl<S> Debug for ProcessCollector<S> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessCollector")
            .field("baseline", &self.baseline)
            .field("cpu_limit_cores", &self.cpu_limit_cores)
            .finish_non_exhaustive()
    }
}

impl<S> ProcessCollector<S> {
    pub fn new(source: S, baseline: ProcessBaseline, cpu_limit: CpuLimitInput) -> Self {
        Self {
            source,
            baseline,
            cpu_limit_cores: cpu_limit_cores(cpu_limit),
        }
    }
}

impl<S: ProcessSource> Collector for ProcessCollector<S> {
    fn collect(&mut self, _now_ms: f64, sink: &mut Sink<'_>) -> Result<(), String> {
        let sample = self.source.sample(self.baseline.cpu)?;
        emit_scheduler_and_memory(&sample, sink);
        let empty_labels = Labels::new();
        if let Some(cores) = cpu_cores(sample.cpu_delta, sample.at_ms, self.baseline.at_ms) {
            sink.emit("scarlett_factory_process_cpu_cores", cores, &empty_labels);
        }
        self.baseline = ProcessBaseline::new(sample.at_ms, sample.cpu_baseline);
        emit_cpu_limit_and_uptime(self.cpu_limit_cores, sample.uptime_seconds * 1_000.0, sink);
        Ok(())
    }
}

fn emit_scheduler_and_memory(sample: &ProcessSnapshot, sink: &mut Sink<'_>) {
    let event_loop = sample.event_loop;
    let empty_labels = Labels::new();
    sink.emit(
        "scarlett_factory_event_loop_delay_ms_count",
        event_loop.count,
        &empty_labels,
    );
    sink.emit(
        "scarlett_factory_event_loop_delay_ms",
        delay_ms(event_loop.mean_ns),
        &labels(&[("stat", "avg")]),
    );
    sink.emit(
        "scarlett_factory_event_loop_delay_ms",
        delay_ms(event_loop.p95_ns),
        &labels(&[("stat", "p95")]),
    );
    sink.emit(
        "scarlett_factory_event_loop_delay_ms",
        delay_ms(event_loop.max_ns),
        &labels(&[("stat", "max")]),
    );
    sink.emit(
        "scarlett_factory_event_loop_utilization",
        event_loop.utilization,
        &empty_labels,
    );
    sink.emit(
        "scarlett_factory_process_memory_bytes",
        sample.memory.rss_bytes,
        &labels(&[("kind", "rss")]),
    );
    sink.emit(
        "scarlett_factory_process_memory_bytes",
        sample.memory.heap_used_bytes,
        &labels(&[("kind", "heap_used")]),
    );
    sink.emit(
        "scarlett_factory_process_memory_bytes",
        sample.memory.heap_limit_bytes,
        &labels(&[("kind", "heap_limit")]),
    );
    sink.emit(
        "scarlett_factory_process_heap_utilization",
        sample.memory.heap_used_bytes / sample.memory.heap_limit_bytes,
        &empty_labels,
    );
}

fn cpu_cores(delta: CpuUsageDelta, current_at_ms: f64, previous_at_ms: f64) -> Option<f64> {
    let elapsed_ms = current_at_ms - previous_at_ms;
    if !elapsed_ms.is_finite() || elapsed_ms <= 0.0 || delta.user_us < 0.0 || delta.system_us < 0.0
    {
        return None;
    }
    let cores = (delta.user_us + delta.system_us) / 1_000.0 / elapsed_ms;
    cores.is_finite().then_some(cores)
}

fn emit_cpu_limit_and_uptime(cpu_limit_cores: f64, uptime_ms: f64, sink: &mut Sink<'_>) {
    let empty_labels = Labels::new();
    sink.emit(
        "scarlett_factory_process_cpu_limit_cores",
        cpu_limit_cores,
        &empty_labels,
    );
    sink.emit(
        "scarlett_factory_process_uptime_ms",
        uptime_ms,
        &empty_labels,
    );
}

fn delay_ms(nanoseconds: f64) -> f64 {
    let delay = nanoseconds / 1_000_000.0 - 20.0;
    if delay <= 0.0 { 0.0 } else { delay }
}
