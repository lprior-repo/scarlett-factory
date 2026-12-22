use super::types::{
    AdoptOptions, BoardMigration, ContextFn, Fut, MigrationChange, Ops, PortResult, ProjectRef,
    RetiredSettings, Scope, SeedOptions, Snapshot,
};
use crate::boards::stored_board::StoredBoard;

pub trait BoardStorage {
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

pub trait Projects {
    fn list_all(&self) -> Fut<PortResult<Vec<ProjectRef>>>;

    fn retired_automation_settings(
        &self,
        _project: ProjectRef,
        _ops: Ops,
    ) -> Option<Fut<PortResult<RetiredSettings>>> {
        None
    }
}

pub trait ProjectSkills {
    fn names(&self, scope: Scope) -> Fut<PortResult<Vec<String>>>;
    fn revision(&self, scope: Scope) -> Fut<PortResult<i64>>;
}
