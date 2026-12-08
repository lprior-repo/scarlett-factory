//! Native port of the Mastra AGENTS.md injector: finds instruction files governing paths that
//! completed tool calls touched and emits a deduplicated `system-reminder` signal for them.

pub mod estimate;
pub mod fs;
pub mod injector;
pub mod lookup;
pub mod messages;
pub mod paths;
pub mod posix;
pub mod truncate;
pub mod win32;
pub mod xml;

pub use fs::{InstructionFs, RealFs};
pub use injector::AgentsMdInjector;
