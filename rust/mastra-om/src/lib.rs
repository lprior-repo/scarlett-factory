//! Observational-memory orchestration over `mastra-memory` (pure helpers) and `mastra-pg`
//! (storage). `reflect` is owned by the reflection side; `observe` by the observe side.

pub mod reflect;

pub mod observe;

pub mod role_inputs;
