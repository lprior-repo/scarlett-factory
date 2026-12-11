use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessorPhase {
    Input,
    InputStep,
    OutputStep,
    ApiError,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessorIo {
    pub phase: ProcessorPhase,
    pub message_list: Value,
    pub system_messages: Value,
    pub messages: Value,
    pub state: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TripWire {
    pub reason: String,
    pub retry: bool,
    pub metadata: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProcessorStep {
    Continue(ProcessorIo),
    Suspend { payload: Value },
    Abort(TripWire),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessorError {
    pub message: String,
}

pub trait Processor: Send + Sync {
    fn id(&self) -> &'static str;
    fn phase(&self) -> ProcessorPhase;
    fn run(&self, io: ProcessorIo) -> Result<ProcessorStep, ProcessorError>;
}
