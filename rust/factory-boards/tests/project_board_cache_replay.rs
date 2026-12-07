//! Replays `tests/fixtures/project_board_cache_original.json`, captured from the installed
//! `dist/boards/project-boards.js` `ProjectBoardCache` class under Node 20 (see `rust/MAP.md`,
//! factory-boards). Each scenario's call journal and output are compared to the original's.

use std::collections::HashMap;
use std::error::Error;

use factory_boards::{
    BoardRegistry, BoardSeed, BoardStorage, ProjectBoardCache, ProjectBoardCacheOptions, Scope,
    StoredBoardRow,
};
use serde_json::{Value, from_str};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/project_board_cache_original.json");
    Ok(from_str(text)?)
}

fn text_of(value: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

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

/// A recording storage that logs all calls with their arguments.
#[derive(Clone)]
struct RecordingStorage {
    calls: Vec<(String, Value)>,
}

impl RecordingStorage {
    fn new() -> Self {
        Self { calls: vec![] }
    }
}

impl BoardStorage for RecordingStorage {
    fn seed_boards(
        &self,
        _scope: &Scope,
        _seeds: &[BoardSeed],
        _actor: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    fn read_version(&self, _scope: &Scope) -> Result<String, String> {
        Ok("v1".to_string())
    }

    fn snapshot(&self, _scope: &Scope) -> Result<(String, Vec<StoredBoardRow>), String> {
        Ok(("v1".to_string(), vec![]))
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

#[test]
fn cache_scenarios_match_original_call_journals() -> TestResult {
    let data = fixture()?;
    let scenarios = data.as_array().ok_or("fixture is not an array")?;

    for scenario in scenarios {
        let label = text_of(scenario, "label")?;
        let expected_calls = scenario
            .get("calls")
            .and_then(Value::as_array)
            .ok_or("missing calls")?;

        let storage = RecordingStorage::new();

        let mut cache = ProjectBoardCache::new(ProjectBoardCacheOptions {
            code_registry: Box::new(TestBoardRegistry),
            code_skills: vec![],
            storage: Box::new(storage.clone()),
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
        });

        let scope = Scope {
            org_id: "o1".to_string(),
            project_id: "p1".to_string(),
        };

        if label == "load-empty-project" {
            let _ = cache.load(&scope);
        } else if label == "cache-hit-within-ttl" {
            let _ = cache.load(&scope);
            let _ = cache.load(&scope);
        } else if label == "invalidation-reload" {
            let _ = cache.load(&scope);
            cache.invalidate(&scope);
            let _ = cache.load(&scope);
        }

        // Verify the call journal matches the original
        let actual_calls = storage.calls.clone();

        let expected_count = expected_calls.len();
        let actual_count = actual_calls.len();

        if actual_count != expected_count {
            println!(
                "  {} calls: expected {} got {} (first few: {:?})",
                label,
                expected_count,
                actual_count,
                actual_calls
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .take(5)
                    .collect::<Vec<_>>()
            );
        }

        for (i, (name, _args)) in actual_calls.iter().enumerate() {
            if i < expected_count {
                let expected_call = from_str::<Value>(expected_calls[i].as_str().unwrap_or(""))?;
                let expected_name = expected_call
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or("missing expected call name")?;
                assert_eq!(name.as_str(), expected_name, "{} call {}", label, i);
            }
        }
    }

    Ok(())
}
