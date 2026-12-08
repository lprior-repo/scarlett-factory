//! The I/O the cache depends on: board storage, the project list, and the project's own skills.

use super::types::{
    AdoptOptions, BoardMigration, ContextFn, Fut, MigrationChange, Ops, PortResult, ProjectRef,
    RetiredSettings, Scope, SeedOptions, Snapshot,
};
use crate::stored_board::StoredBoard;

/// The stored-boards storage (`StoredBoardsStorage` in the original).
pub trait BoardStorage {
    /// The board keys already stored in the project; `None` when storage can't tell.
    fn seeded_board_keys(&self, scope: Scope) -> Fut<PortResult<Option<Vec<String>>>>;
    fn seed_boards(
        &self,
        scope: Scope,
        seeds: Vec<StoredBoard>,
        options: SeedOptions,
    ) -> Fut<PortResult<()>>;
    fn adopt_seed(
        &self,
        scope: Scope,
        seed: StoredBoard,
        options: AdoptOptions,
    ) -> Fut<PortResult<()>>;
    fn read_version(&self, scope: Scope) -> Fut<PortResult<String>>;
    fn snapshot(&self, scope: Scope) -> Fut<PortResult<Snapshot>>;
    fn apply_board_migrations(
        &self,
        scope: Scope,
        migrations: Vec<BoardMigration>,
        context: ContextFn,
    ) -> Fut<PortResult<Vec<MigrationChange>>>;
}

/// The projects Factory serves.
pub trait Projects {
    fn list_all(&self) -> Fut<PortResult<Vec<ProjectRef>>>;

    /// The automation settings a project still carries from before boards, read through `ops`.
    /// `None` when this source has no such method; the inner `None` is a project without them.
    fn retired_automation_settings(
        &self,
        _project: ProjectRef,
        _ops: Ops,
    ) -> Option<Fut<PortResult<RetiredSettings>>> {
        None
    }
}

/// The skills a project created for its own boards.
pub trait ProjectSkills {
    /// The names of the skills the project created.
    fn names(&self, scope: Scope) -> Fut<PortResult<Vec<String>>>;
    fn revision(&self, scope: Scope) -> Fut<PortResult<i64>>;
}
