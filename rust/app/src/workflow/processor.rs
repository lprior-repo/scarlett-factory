//! Processor contract for the code-agent workflows.
//!
//! A processor runs as the workflow step `processor:<id>`. Its private state is a
//! per-processor map, never the run context. Shapes marked UNVERIFIED are not yet
//! checked against the shipped @mastra/core dist and may change.

use serde_json::{Map, Value};

/// Which step wrapper runs a processor. Phase names match the oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessorPhase {
    /// Runs once before the first model step (`code-agent-input-processor`).
    Input,
    /// Runs before each model step.
    InputStep,
    /// Runs on each model output (`code-agent-output-processor`).
    OutputStep,
    /// Runs when the model API returns an error (`processAPIError`).
    ApiError,
}

/// Data a processor reads and writes. `message_list`, `system_messages` and `messages`
/// stay opaque JSON until the message model is ported. UNVERIFIED for the input side.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessorIo {
    pub phase: ProcessorPhase,
    pub message_list: Value,
    pub system_messages: Value,
    pub messages: Value,
    /// The processor's own state, e.g. `{"startNoticeEmitted": true}`.
    pub state: Map<String, Value>,
}

/// Abort signal that ends the run early. UNVERIFIED: field set follows mastra's tripwire.
#[derive(Debug, Clone, PartialEq)]
pub struct TripWire {
    pub reason: String,
    pub retry: bool,
    pub metadata: Value,
}

/// Result of one processor call.
#[derive(Debug, Clone, PartialEq)]
pub enum ProcessorStep {
    /// Continue with the updated io.
    Continue(ProcessorIo),
    /// Suspend the step; `payload` becomes the suspend payload. UNVERIFIED shape.
    Suspend { payload: Value },
    /// End the run with a tripwire.
    Abort(TripWire),
}

/// Failure inside a processor, distinct from a deliberate abort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessorError {
    pub message: String,
}

/// A processor. Its semantics are pure over `ProcessorIo`; storage goes through
/// the store traits defined alongside each processor.
pub trait Processor: Send + Sync {
    /// Step id is `processor:{id()}`.
    fn id(&self) -> &'static str;
    fn phase(&self) -> ProcessorPhase;
    fn run(&self, io: ProcessorIo) -> Result<ProcessorStep, ProcessorError>;
}
