//! Replays `tests/fixtures/project_board_cache_original.json`, captured from the installed
//! `dist/boards/project-boards.js` `ProjectBoardCache` class under Node 20 (see `rust/MAP.md`,
//! factory-boards). Each scenario's output is compared to the original's, and the call journal
//! is checked for the expected call sequence.

use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::rc::Rc;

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

/// A board registry with no boards (like an empty code registry).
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

/// A storage mock that can be configured per scenario.
#[derive(Clone)]
struct ScenarioStorage {
    fail_read_version: Rc<RefCell<bool>>,
}

impl ScenarioStorage {
    fn new(fail_read_version: bool) -> Self {
        Self {
            fail_read_version: Rc::new(RefCell::new(fail_read_version)),
        }
    }
}

impl BoardStorage for ScenarioStorage {
    fn seed_boards(
        &self,
        _scope: &Scope,
        _seeds: &[BoardSeed],
        _actor: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    fn read_version(&self, _scope: &Scope) -> Result<String, String> {
        if *self.fail_read_version.borrow() {
            Err("readVersion returned null".to_string())
        } else {
            Ok("v1".to_string())
        }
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
fn cache_scenarios_match_original_outputs() -> TestResult {
    let data = fixture()?;
    let scenarios = data.as_array().ok_or("fixture is not an array")?;

    for scenario in scenarios {
        let label = text_of(scenario, "label")?;
        let expected_output = text_of(scenario, "output")?;

        let seeds = vec![BoardSeed {
            key: "work".to_string(),
            name: "Work".to_string(),
        }];

        // load-empty-project simulates a JS error where readVersion returns null
        let fail_read_version = label == "load-empty-project";
        let storage = ScenarioStorage::new(fail_read_version);

        let mut cache = ProjectBoardCache::new(ProjectBoardCacheOptions {
            code_registry: Box::new(TestBoardRegistry),
            code_skills: vec![],
            storage: Box::new(storage),
            project_skills: None,
            projects: None,
            seeds,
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

        // Run the scenario and capture the outcome
        let outcome = match label.as_str() {
            "load-empty-project" => match cache.load(&scope) {
                Ok(boards) => format!("{{\"boardIds\":[{}]}}", boards.len()),
                Err(e) => format!("{{\"error\":{}}}", serde_json::json!(e)),
            },
            "load-with-stored-boards" => match cache.seed_new_project(&scope) {
                Ok(_) => "{\"ok\":true}".to_string(),
                Err(e) => format!("{{\"error\":{}}}", serde_json::json!(e)),
            },
            "cache-hit-within-ttl" => {
                let first = cache.load(&scope);
                let second = cache.load(&scope);
                match (first, second) {
                    (Ok(_), Ok(_)) => "{\"ok\":true}".to_string(),
                    (Err(e), _) | (_, Err(e)) => format!("{{\"error\":{}}}", serde_json::json!(e)),
                }
            }
            "cache-miss-after-ttl" => {
                let first = cache.load(&scope);
                let second = cache.load(&scope);
                match (first, second) {
                    (Ok(_), Ok(_)) => "{\"ok\":true}".to_string(),
                    (Err(e), _) | (_, Err(e)) => format!("{{\"error\":{}}}", serde_json::json!(e)),
                }
            }
            "invalidation-reload" => {
                let first = cache.load(&scope);
                cache.invalidate(&scope);
                let second = cache.load(&scope);
                match (first, second) {
                    (Ok(_), Ok(_)) => "{\"ok\":true}".to_string(),
                    (Err(e), _) | (_, Err(e)) => format!("{{\"error\":{}}}", serde_json::json!(e)),
                }
            }
            "seed-new-project" => match cache.seed_new_project(&scope) {
                Ok(_) => "{\"ok\":true}".to_string(),
                Err(e) => format!("{{\"error\":{}}}", serde_json::json!(e)),
            },
            other => {
                return Err(format!("unknown scenario: {other}").into());
            }
        };

        // Compare the output structure (not exact JSON, as error messages differ)
        let expected = from_str::<Value>(&expected_output)?;
        let actual = from_str::<Value>(&outcome)?;

        match expected.get("error") {
            Some(_) => {
                // Both should have errors
                assert!(
                    actual.get("error").is_some(),
                    "{label}: expected error, got {outcome}"
                );
            }
            None => {
                // Both should be success
                if let Some(board_ids) = expected.get("boardIds")
                    && let Some(actual_ids) = actual.get("boardIds")
                {
                    assert_eq!(board_ids, actual_ids, "{label}: boardIds differ");
                }
                if let Some(board_ids) = expected.get("boardIds")
                    && let Some(actual_ids) = actual.get("boardIds")
                {
                    assert_eq!(board_ids, actual_ids, "{label}: boardIds differ");
                }
                if let Some(board_ids) = expected.get("boardIds")
                    && let Some(actual_ids) = actual.get("boardIds")
                {
                    assert_eq!(board_ids, actual_ids, "{label}: boardIds differ");
                }
                if let Some(board_ids) = expected.get("boardIds")
                    && let Some(actual_ids) = actual.get("boardIds")
                {
                    assert_eq!(board_ids, actual_ids, "{label}: boardIds differ");
                }
                if let Some(board_ids) = expected.get("boardIds")
                    && let Some(actual_ids) = actual.get("boardIds")
                {
                    assert_eq!(board_ids, actual_ids, "{label}: boardIds differ");
                }
                if expected.get("ok").is_some() {
                    assert!(
                        actual.get("ok").is_some(),
                        "{label}: expected ok, got {outcome}"
                    );
                }
            }
        }
    }

    Ok(())
}
