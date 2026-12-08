//! Replays `tests/fixtures/project_board_cache_capture.json`, captured by
//! `tests/capture_board_cache.mjs` from the installed `ProjectBoardCache`
//! (`dist/boards/project-boards.js`). Every scenario's setup, port responses and steps are fed
//! verbatim to the Rust cache through fake ports; the journal it produces (every port call with
//! its arguments, hook results, warnings, console lines, step results) must equal the journal the
//! JS class produced. Nothing here knows a scenario by name.

mod support;

use std::error::Error;
use std::rc::Rc;

use factory_boards::board_definition::board_definition_of;
use factory_boards::compile_stored_board;
use factory_boards::review_board::review_seed;
use factory_boards::work_seed_with_triage;
use serde_json::Value;
use support::json::definition_json;
use support::run::{Library, run_scenario};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    // FUZZ_FIXTURE replays another capture (see tests/fuzz_board_cache.mjs) in place of the committed one.
    match std::env::var("FUZZ_FIXTURE") {
        Ok(path) => Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?),
        Err(_) => Ok(serde_json::from_str(include_str!(
            "fixtures/project_board_cache_capture.json"
        ))?),
    }
}

fn library(fixture: &Value) -> Result<Rc<Library>, Box<dyn Error>> {
    Ok(Rc::new(Library {
        code_boards: fixture
            .get("codeBoards")
            .cloned()
            .ok_or("fixture needs codeBoards")?,
        definitions: fixture
            .get("definitions")
            .cloned()
            .ok_or("fixture needs definitions")?,
    }))
}

/// Replaces every `{ "$ref": name }` with the named library definition.
fn expand(value: &Value, definitions: &Value) -> Value {
    match value {
        Value::Object(map) => match (map.get("$ref").and_then(Value::as_str), map.len()) {
            (Some(name), 1) => definitions.get(name).cloned().unwrap_or(Value::Null),
            _ => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), expand(v, definitions)))
                    .collect(),
            ),
        },
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| expand(item, definitions)).collect())
        }
        other => other.clone(),
    }
}

fn scenarios(fixture: &Value) -> Result<&Vec<Value>, Box<dyn Error>> {
    Ok(fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture needs scenarios")?)
}

#[test]
fn the_fixture_holds_every_captured_scenario() -> TestResult {
    let fixture = fixture()?;
    let declared = fixture
        .get("scenarioCount")
        .and_then(Value::as_u64)
        .ok_or("fixture needs scenarioCount")?;
    if std::env::var("FUZZ_FIXTURE").is_err() {
        assert_eq!(declared, 150);
    }
    assert_eq!(scenarios(&fixture)?.len() as u64, declared);
    let mut names: Vec<&str> = scenarios(&fixture)?
        .iter()
        .filter_map(|s| s.get("name").and_then(Value::as_str))
        .collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len() as u64, declared, "scenario names are unique");
    Ok(())
}

#[test]
fn every_captured_scenario_replays_to_the_same_journal() -> TestResult {
    let fixture = fixture()?;
    let library = library(&fixture)?;
    let mut failures = Vec::new();
    for scenario in scenarios(&fixture)? {
        let name = scenario.get("name").and_then(Value::as_str).unwrap_or("?");
        let expected = expand(
            scenario.get("events").ok_or("scenario needs events")?,
            &library.definitions,
        );
        match run_scenario(&library, scenario) {
            Ok(actual) if Value::Array(actual.clone()) == expected => {}
            Ok(actual) => {
                if let Ok(dir) = std::env::var("FUZZ_DUMP") {
                    let _ = std::fs::write(
                        format!("{dir}/{name}.rust.json"),
                        Value::Array(actual.clone()).to_string(),
                    );
                }
                failures.push(format!("{name}: {}", first_difference(&actual, &expected)))
            }
            Err(error) => failures.push(format!("{name}: replay failed: {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} scenarios differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}

/// The first place two JSON values differ, as a path with both sides.
fn diff(path: &str, left: &Value, right: &Value) -> Option<String> {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let keys = a.keys().chain(b.keys());
            keys.filter_map(|k| {
                diff(
                    &format!("{path}.{k}"),
                    a.get(k).unwrap_or(&Value::Null),
                    b.get(k).unwrap_or(&Value::Null),
                )
            })
            .next()
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (x, y))| diff(&format!("{path}[{i}]"), x, y)),
        _ if left == right => None,
        _ => Some(format!("{path}: rust {left} / js {right}")),
    }
}

fn first_difference(actual: &[Value], expected: &Value) -> String {
    let expected = expected.as_array().map_or(&[][..], Vec::as_slice);
    for (index, (got, want)) in actual.iter().zip(expected).enumerate() {
        if got != want {
            let place = diff(&format!("event {index}"), got, want).unwrap_or_default();
            return place;
        }
    }
    format!(
        "rust has {} events, js has {}",
        actual.len(),
        expected.len()
    )
}

#[test]
fn code_boards_built_from_the_capture_round_trip_to_their_definitions() -> TestResult {
    let fixture = fixture()?;
    let library = library(&fixture)?;
    let boards = fixture
        .get("codeBoards")
        .and_then(Value::as_object)
        .ok_or("codeBoards")?;
    for (name, entry) in boards {
        let code = library.board(name).map_err(Box::<dyn Error>::from)?;
        let rebuilt = definition_json(&board_definition_of(&code.board));
        let want = entry.get("definition").ok_or("definition")?;
        assert_eq!(diff(name, &rebuilt, want), None);
        // The stored definition compiles back to a board with the same definition.
        let again = compile_stored_board(&board_definition_of(&code.board), None)
            .map_err(|error| error.message().to_owned())?;
        assert_eq!(definition_json(&board_definition_of(&again)), rebuilt);
    }
    Ok(())
}

#[test]
fn factory_seeds_equal_the_captured_definitions() -> TestResult {
    let fixture = fixture()?;
    let definitions = fixture.get("definitions").ok_or("definitions")?;
    let triage = definitions.get("work-triage").ok_or("work-triage")?;
    assert_eq!(
        diff(
            "work-triage",
            &definition_json(&work_seed_with_triage()),
            triage
        ),
        None
    );
    let review = definitions.get("review").ok_or("review")?;
    assert_eq!(
        diff("review", &definition_json(&review_seed()), review),
        None
    );
    Ok(())
}
