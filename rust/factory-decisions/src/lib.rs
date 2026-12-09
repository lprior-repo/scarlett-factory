//! Pure logic of the Factory decision routes (`@mastra/factory` `dist/work-items/decision-actions.js`,
//! `dist/rules/decision-applicability.js`, `dist/routes/decision-wire.js`, `dist/routes/automation-runs.js`,
//! `dist/boards/legacy-plan-role.js`).
//!
//! Storage, work-item reads, audit writes and board definitions sit behind the traits defined in
//! [`consent`], [`applicability`] and [`automation_run`]. See `rust/MAP.md` § factory-decisions for
//! what is and is not ported.

pub mod applicability;
pub mod automation_run;
pub mod consent;
pub mod decision;
mod js_compat;
pub mod js_date;
pub mod public_failure_reason;
pub mod query;
