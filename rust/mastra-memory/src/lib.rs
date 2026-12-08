//! Native ports of Factory's per-session memory and embedder seams, and of the
//! Knowledge route guards that decide which scopes a caller may read.
//!
//! Each module is a literal port of one installed `@mastra/factory` or
//! `@mastra/code-sdk` source file; see `rust/MAP.md` for open dependencies.

pub mod om;
pub mod embedder;
pub mod js;
pub mod knowledge_params;
pub mod knowledge_scope;
pub mod knowledge_view;
pub mod memory_settings;
pub mod org_seed;
