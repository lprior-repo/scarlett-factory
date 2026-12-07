//! Rust port of the non-streaming agent-turn pure logic in `@mastra/factory`:
//! model packs and stored model selection, routed model defaults, reply
//! credential stamping, session org seeding, memory-setting hydration and
//! default-model hydration.
//!
//! Provider HTTP, the tool loop and tenant credential storage sit behind traits
//! in their modules; see `MAP.md`.

pub mod model_packs;
