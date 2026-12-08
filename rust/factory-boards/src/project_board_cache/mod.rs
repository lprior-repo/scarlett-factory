//! `ProjectBoardCache` of `dist/boards/project-boards.js`: the per-project board cache.
//!
//! The ports it depends on are traits ([`BoardStorage`], [`Projects`], [`ProjectSkills`]); the
//! tests replay journals captured from the real JS class against them.

mod cache;
mod compile;
mod flight;
#[cfg(test)]
mod flight_tests;
mod ports;
mod seeding;
mod types;

pub use cache::{ForProject, ProjectBoardCache, ProjectBoardCacheOptions};
pub use ports::{BoardStorage, ProjectSkills, Projects};
pub use types::{
    AdoptOptions, BeforeAdopt, BeforeSeed, BoardDescription, BoardDetails, BoardMigration, Clock,
    CodeBoard, Console, ContextFn, DetailsSource, Fut, MigrationChange, MigrationContext,
    OccupiedPhases, OccupiedPhasesFn, Ops, PortResult, ProjectRef, ReleaseReviewCards,
    RetiredSettings, ReviewBoardInUse, Scope, SeedOptions, Snapshot, StderrConsole, Warn,
};
