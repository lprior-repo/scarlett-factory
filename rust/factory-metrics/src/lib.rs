//! Pure logic of the Factory metrics subsystem (`@mastra/factory` `dist/metrics/*`).
//!
//! Ported: metric-group and interval configuration, the in-process counter/timing
//! aggregator with its per-tick record budget, intake sweep metrics, and sandbox phase
//! and command labels.

mod config;
mod intake;
mod metrics;
mod process;
mod sandbox;

pub use config::{
    DEFAULT_INTERVAL_MS, DEFAULT_MAX_PER_MINUTE, GroupRequest, METRIC_GROUPS, MetricsConfig,
    MetricsOption, Service, js_number, metrics_service, resolve_metrics_config,
};
pub use intake::{IntakeSweeps, SweepResult, keep_intake_source, record_intake_event};
pub use metrics::{Collector, Emitted, FactoryMetrics, Labels, Sink, TickReport, labels};
pub use process::{
    CpuLimitInput, CpuSnapshot, CpuUsageDelta, EventLoopSnapshot, MemorySnapshot, ProcessBaseline,
    ProcessCollector, ProcessSnapshot, ProcessSource, cpu_limit_cores,
};
pub use sandbox::{
    command_step_label, record_sandbox_command, record_workspace_phase, workspace_phase_label,
};
