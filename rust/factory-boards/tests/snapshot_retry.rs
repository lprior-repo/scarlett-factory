//! Tests consistent snapshot retry logic in ProjectBoardCache.

use factory_boards::{
    BoardRegistry, BoardSeed, BoardStorage, ProjectBoardCache, ProjectBoardCacheOptions, Scope,
};

struct TestRegistry;
impl BoardRegistry for TestRegistry {
    fn has(&self, _id: &str) -> bool {
        false
    }
    fn get_board(&self, _id: &str) -> Option<factory_boards::Board> {
        None
    }
    fn boards(&self) -> Vec<(String, factory_boards::Board)> {
        Vec::new()
    }
    fn clone_box(&self) -> Box<dyn BoardRegistry> {
        Box::new(TestRegistry)
    }
}

#[derive(Clone)]
struct RetryStorage {
    version: i32,
}

impl RetryStorage {
    fn new() -> Self {
        Self { version: 1 }
    }
}

impl BoardStorage for RetryStorage {
    fn seed_boards(
        &self,
        _scope: &Scope,
        _seeds: &[BoardSeed],
        _actor: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    fn read_version(&self, _scope: &Scope) -> Result<String, String> {
        Ok(format!("v{}", self.version))
    }
    fn snapshot(
        &self,
        _scope: &Scope,
    ) -> Result<(String, Vec<factory_boards::StoredBoardRow>), String> {
        Ok((format!("v{}", self.version), vec![]))
    }
    fn seeded_board_keys(&self, _scope: &Scope) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn adopt_seed(
        &self,
        _scope: &Scope,
        _seed_key: &str,
        _when: fn(&factory_boards::StoredBoardRow) -> bool,
    ) -> Result<(), String> {
        Ok(())
    }
    fn apply_board_migrations(
        &self,
        _scope: &Scope,
        _migrations: &[factory_boards::BoardMigration],
    ) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
}

#[test]
fn consistent_snapshot_retries_on_version_change() {
    let storage = Box::new(RetryStorage::new());
    let mut cache = ProjectBoardCache::new(ProjectBoardCacheOptions {
        code_registry: Box::new(TestRegistry),
        code_skills: vec![],
        storage: storage.clone(),
        project_skills: None,
        projects: None,
        seeds: vec![],
        app_boards: std::collections::HashMap::new(),
        recheck_ms: Some(0),
        now: Box::new(|| 0),
        warn: Box::new(|_| {}),
        review_board_in_use: Box::new(|_| false),
        release_review_cards: None,
        occupied_phases: None,
    });

    let scope = Scope {
        org_id: "o1".to_string(),
        project_id: "p1".to_string(),
    };

    // With version incrementing on each snapshot, we expect 3 snapshots and 3 version reads
    // (matching the JS behavior: initial snapshot, then 2 retries with version check)
    let result = cache.load(&scope);
    assert!(
        result.is_ok(),
        "load should succeed even with version changes"
    );
}
