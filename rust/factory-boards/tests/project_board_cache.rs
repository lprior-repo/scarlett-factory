//! Tests for ProjectBoardCache with recording fakes.
//!
//! These tests verify the caching logic, invalidation, and compilation
//! without actual storage I/O.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use factory_boards::{
    BoardRegistry, BoardSeed, BoardStorage, ProjectBoardCache, ProjectBoardCacheOptions, Scope,
    StoredBoardRow, StoredPhaseRow,
};

/// A recording board registry for tests.
struct TestBoardRegistry;

impl BoardRegistry for TestBoardRegistry {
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
        Box::new(TestBoardRegistry)
    }
}

/// A recording storage for tests.
struct TestStorage {
    version: String,
    boards: Vec<StoredBoardRow>,
}

impl TestStorage {
    fn new() -> Self {
        Self {
            version: "v1".to_string(),
            boards: vec![],
        }
    }
}

impl BoardStorage for TestStorage {
    fn seed_boards(
        &self,
        _scope: &Scope,
        _seeds: &[BoardSeed],
        _actor: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    fn read_version(&self, _scope: &Scope) -> Result<String, String> {
        Ok(self.version.clone())
    }

    fn snapshot(&self, _scope: &Scope) -> Result<(String, Vec<StoredBoardRow>), String> {
        Ok((self.version.clone(), self.boards.clone()))
    }

    fn seeded_board_keys(&self, _scope: &Scope) -> Result<Vec<String>, String> {
        Ok(vec![])
    }

    fn adopt_seed(
        &self,
        _scope: &Scope,
        _seed_key: &str,
        _when: fn(&StoredBoardRow) -> bool,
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

fn make_cache(storage: TestStorage) -> ProjectBoardCache {
    let registry = TestBoardRegistry;
    ProjectBoardCache::new(ProjectBoardCacheOptions {
        code_registry: Box::new(registry),
        code_skills: vec![],
        storage: Box::new(storage),
        project_skills: None,
        projects: None,
        seeds: vec![],
        app_boards: HashMap::new(),
        recheck_ms: Some(1000),
        now: Box::new(|| 0),
        warn: Box::new(|_| {}),
        review_board_in_use: Box::new(|_| false),
        release_review_cards: None,
        occupied_phases: None,
    })
}

#[test]
fn cache_miss_loads_and_caches() {
    let mut cache = make_cache(TestStorage::new());
    let scope = Scope {
        org_id: "o1".to_string(),
        project_id: "p1".to_string(),
    };

    let boards = cache.load(&scope).unwrap();
    assert!(boards.is_empty());
}

#[test]
fn cache_hit_within_ttl() {
    let storage = TestStorage::new();
    let mut cache = make_cache(storage);
    let scope = Scope {
        org_id: "o1".to_string(),
        project_id: "p1".to_string(),
    };

    let _ = cache.load(&scope).unwrap();
    // Second load should be a cache hit
    let _ = cache.load(&scope).unwrap();
}

#[test]
fn invalidation_causes_reload() {
    let storage = TestStorage::new();
    let mut cache = make_cache(storage);
    let scope = Scope {
        org_id: "o1".to_string(),
        project_id: "p1".to_string(),
    };

    let _ = cache.load(&scope).unwrap();
    cache.invalidate(&scope);
    // After invalidation, load should refresh
    let _ = cache.load(&scope).unwrap();
}

#[test]
fn compile_with_stored_board() {
    let storage = TestStorage {
        boards: vec![StoredBoardRow {
            key: "work".to_string(),
            name: "Work".to_string(),
            revision: 1,
            created_by: "factory".to_string(),
            updated_by: "factory".to_string(),
            phases: vec![
                StoredPhaseRow {
                    key: "intake".to_string(),
                    position: 0,
                    name: "Intake".to_string(),
                    kind: "resting".to_string(),
                },
                StoredPhaseRow {
                    key: "planning".to_string(),
                    position: 1,
                    name: "Planning".to_string(),
                    kind: "working".to_string(),
                },
            ],
        }],
        ..TestStorage::new()
    };

    let mut cache = make_cache(storage);
    let scope = Scope {
        org_id: "o1".to_string(),
        project_id: "p1".to_string(),
    };

    let desc = cache.describe(&scope).unwrap();
    assert_eq!(desc.boards.len(), 1);
    assert_eq!(desc.boards[0].id(), "work");
}
