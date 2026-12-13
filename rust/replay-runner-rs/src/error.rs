use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq, Error, Serialize, Deserialize)]
pub enum ReplayError {
    #[error("invalid replay plan: {message}")]
    InvalidPlan { message: String },
    #[error("server spawn failed: {message}")]
    Spawn { message: String },
    #[error("readiness probe failed: {message}")]
    ReadinessProbe { message: String },
    #[error("server not ready within {millis}ms after {attempts} attempts")]
    ReadinessTimeout { millis: u64, attempts: u32 },
    #[error("intake request failed: {message}")]
    IntakeRequest { message: String },
    #[error("intake returned status {status}")]
    IntakeStatus { status: u16 },
    #[error("prepare returned status {status}")]
    PrepareStatus { status: u16 },
    #[error("no SSE stream available: {message}")]
    StreamUnavailable { message: String },
    #[error("SSE stream failed: {message}")]
    Stream { message: String },
    #[error("expected event was never streamed: {event}")]
    EventMissing { event: String },
    #[error("durable row query failed: {message}")]
    RowQuery { message: String },
    #[error("no durable row for query: {sql}")]
    RowMissing { sql: String },
    #[error("durable row diverged: {message}")]
    RowDiverged { message: String },
    #[error("no durable row contains {text:?} ({rows} rows checked)")]
    RowContainsMissing { text: String, rows: usize },
    #[error("server stop failed: {message}")]
    Stop { message: String },
    #[error("http client build failed: {message}")]
    Client { message: String },
    #[error("approval request failed: {message}")]
    Approval { message: String },
    #[error("approval returned status {status}")]
    ApprovalStatus { status: u16 },
    #[error("read request failed: {message}")]
    ReadApi { message: String },
    #[error("read returned status {status}")]
    ReadStatus { status: u16 },
    #[error("read payload diverged: {message}")]
    ReadDiverged { message: String },
}
