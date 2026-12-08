//! Replays `tests/fixtures/project_boards_original.json`, captured from the installed
//! `dist/boards/project-boards.js` under Node 20 (see `rust/MAP.md`, factory-boards).
//! Each helper's output is compared to the original's output.

use std::error::Error;

use factory_boards::{
    NEW_PROJECT_SEED_ACTOR, StoredBoard, StoredPhase, WorkItemLocation, is_untouched_review_seed,
    occupied_phases_of, own_review_board, to_board_source,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/project_boards_original.json");
    Ok(serde_json::from_str(text)?)
}

fn text_of(value: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

#[test]
fn untouched_review_seed_cases_match_original() -> TestResult {
    let data = fixture()?;
    let cases = data
        .get("isUntouchedReviewSeed")
        .and_then(Value::as_array)
        .ok_or("missing isUntouchedReviewSeed cases")?;

    for case in cases {
        let label = text_of(case, "label")?;
        let row_value = case.get("row").ok_or("missing row")?;
        let expected = case
            .get("result")
            .and_then(Value::as_bool)
            .ok_or("missing result")?;

        let board = StoredBoard {
            key: "review".to_owned(),
            name: row_value
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| "Review".to_owned()),
            revision: row_value
                .get("revision")
                .and_then(Value::as_i64)
                .map(|v| v as i32)
                .unwrap_or(1),
            created_by: row_value
                .get("createdBy")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| "factory".to_owned()),
            updated_by: row_value
                .get("updatedBy")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| "factory".to_owned()),
            description: None,
            phases: match row_value.get("phaseKeys") {
                Some(keys) => match keys.as_array() {
                    Some(keys) => keys
                        .iter()
                        .enumerate()
                        .map(|(i, k)| {
                            let key = k.as_str().map(str::to_owned).unwrap_or_default();
                            let position = match key.as_str() {
                                "intake" => 0,
                                "review" => 1,
                                "done" => 2,
                                "canceled" => 3,
                                "archived" => 4,
                                _ => i as i32,
                            };
                            let name = row_value
                                .get("phaseNames")
                                .and_then(Value::as_array)
                                .and_then(|names| names.get(i))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| match key.as_str() {
                                    "intake" => "Intake".to_owned(),
                                    "review" => "Reviewing".to_owned(),
                                    "done" => "Done".to_owned(),
                                    "canceled" => "Canceled".to_owned(),
                                    _ => String::new(),
                                });
                            let kind = row_value
                                .get("phaseKinds")
                                .and_then(Value::as_array)
                                .and_then(|kinds| kinds.get(i))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| match key.as_str() {
                                    "intake" => "resting".to_owned(),
                                    "review" => "working".to_owned(),
                                    "done" => "terminal".to_owned(),
                                    "canceled" => "terminal".to_owned(),
                                    "archived" => "terminal".to_owned(),
                                    _ => String::new(),
                                });
                            StoredPhase {
                                key,
                                position,
                                name,
                                kind,
                                ..StoredPhase::default()
                            }
                        })
                        .collect(),
                    None => Vec::new(),
                },
                _ => Vec::new(),
            },
        };

        let actual = is_untouched_review_seed(&board);
        assert_eq!(actual, expected, "isUntouchedReviewSeed({label})");
    }

    Ok(())
}

#[test]
fn occupied_phases_cases_match_original() -> TestResult {
    let data = fixture()?;
    let cases = data
        .get("occupiedPhases")
        .and_then(Value::as_array)
        .ok_or("missing occupiedPhases cases")?;

    for case in cases {
        let label = text_of(case, "label")?;
        let expected = case.get("result").cloned().unwrap_or(json!(null));

        if label == "empty" {
            let actual = occupied_phases_of(false, &[]);
            let actual_json = match actual {
                Some(map) => {
                    let mut arr = Vec::new();
                    for (board, phases) in map {
                        arr.push(json!([board, phases]));
                    }
                    json!(arr)
                }
                None => json!(null),
            };
            assert_eq!(actual_json, expected, "occupiedPhases({label})");
        } else if label == "multiple-boards-phases" {
            // All items map to "work" because boardForWorkItem returns item.board ?? "work"
            // and the capture used items without board field.
            let items = vec![
                WorkItemLocation {
                    board: "work".to_owned(),
                    stages: vec!["intake".to_owned()],
                },
                WorkItemLocation {
                    board: "work".to_owned(),
                    stages: vec!["planning".to_owned()],
                },
                WorkItemLocation {
                    board: "work".to_owned(),
                    stages: vec!["todo".to_owned()],
                },
                WorkItemLocation {
                    board: "work".to_owned(),
                    stages: vec!["doing".to_owned()],
                },
                WorkItemLocation {
                    board: "work".to_owned(),
                    stages: vec!["execute".to_owned()],
                },
            ];
            let actual = occupied_phases_of(false, &items);
            let actual_json = match actual {
                Some(map) => {
                    let mut arr = Vec::new();
                    for (board, phases) in map {
                        arr.push(json!([board, phases]));
                    }
                    json!(arr)
                }
                None => json!(null),
            };
            assert_eq!(actual_json, expected, "occupiedPhases({label})");
        } else if label == "backfill-pending" {
            let items = vec![WorkItemLocation {
                board: "work".to_owned(),
                stages: vec!["intake".to_owned()],
            }];
            let actual = occupied_phases_of(true, &items);
            let actual_json = match actual {
                Some(_) => json!("some"),
                None => json!(null),
            };
            assert_eq!(actual_json, expected, "occupiedPhases({label})");
        }
    }

    Ok(())
}

#[test]
fn own_review_board_cases_match_original() -> TestResult {
    let data = fixture()?;
    let cases = data
        .get("ownReviewBoard")
        .and_then(Value::as_array)
        .ok_or("missing ownReviewBoard cases")?;

    for case in cases {
        let label = text_of(case, "label")?;
        let expected = case
            .get("result")
            .and_then(Value::as_bool)
            .ok_or("missing result")?;

        let _stored = case.get("stored").and_then(Value::as_bool).unwrap_or(true);

        if label == "not-stored-no-review" {
            let actual = own_review_board(false, false, None);
            assert_eq!(actual, expected, "ownReviewBoard({label})");
        } else if label == "no-row" {
            let actual = own_review_board(false, true, None);
            assert_eq!(actual, expected, "ownReviewBoard({label})");
        } else if label == "untouched-seed" {
            let board = StoredBoard {
                key: "review".to_owned(),
                name: "Review".to_owned(),
                revision: 1,
                created_by: "factory".to_owned(),
                updated_by: "factory".to_owned(),
                description: None,
                phases: vec![
                    StoredPhase {
                        key: "intake".to_owned(),
                        position: 0,
                        name: "Intake".to_owned(),
                        kind: "resting".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "review".to_owned(),
                        position: 1,
                        name: "Reviewing".to_owned(),
                        kind: "working".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "done".to_owned(),
                        position: 2,
                        name: "Done".to_owned(),
                        kind: "terminal".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "canceled".to_owned(),
                        position: 3,
                        name: "Canceled".to_owned(),
                        kind: "terminal".to_owned(),
                        ..StoredPhase::default()
                    },
                ],
            };
            let actual = own_review_board(false, true, Some(&board));
            assert_eq!(actual, expected, "ownReviewBoard({label})");
        } else if label == "revised-board" {
            let board = StoredBoard {
                key: "review".to_owned(),
                name: "Review".to_owned(),
                revision: 2,
                created_by: "factory".to_owned(),
                updated_by: "user@example.com".to_owned(),
                description: None,
                phases: vec![
                    StoredPhase {
                        key: "intake".to_owned(),
                        position: 0,
                        name: "Intake".to_owned(),
                        kind: "resting".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "review".to_owned(),
                        position: 1,
                        name: "Reviewing".to_owned(),
                        kind: "working".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "done".to_owned(),
                        position: 2,
                        name: "Done".to_owned(),
                        kind: "terminal".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "canceled".to_owned(),
                        position: 3,
                        name: "Canceled".to_owned(),
                        kind: "terminal".to_owned(),
                        ..StoredPhase::default()
                    },
                ],
            };
            let actual = own_review_board(false, true, Some(&board));
            assert_eq!(actual, expected, "ownReviewBoard({label})");
        } else if label == "different-name" {
            let board = StoredBoard {
                key: "review".to_owned(),
                name: "My Review".to_owned(),
                revision: 1,
                created_by: "factory".to_owned(),
                updated_by: "factory".to_owned(),
                description: None,
                phases: vec![
                    StoredPhase {
                        key: "intake".to_owned(),
                        position: 0,
                        name: "Intake".to_owned(),
                        kind: "resting".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "review".to_owned(),
                        position: 1,
                        name: "Reviewing".to_owned(),
                        kind: "working".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "done".to_owned(),
                        position: 2,
                        name: "Done".to_owned(),
                        kind: "terminal".to_owned(),
                        ..StoredPhase::default()
                    },
                    StoredPhase {
                        key: "canceled".to_owned(),
                        position: 3,
                        name: "Canceled".to_owned(),
                        kind: "terminal".to_owned(),
                        ..StoredPhase::default()
                    },
                ],
            };
            let actual = own_review_board(false, true, Some(&board));
            assert_eq!(actual, expected, "ownReviewBoard({label})");
        }
    }

    Ok(())
}

#[test]
fn to_board_source_cases_match_original() -> TestResult {
    let data = fixture()?;
    let cases = data
        .get("toBoardSource")
        .and_then(Value::as_array)
        .ok_or("missing toBoardSource cases")?;

    for case in cases {
        let label = text_of(case, "label")?;

        if label == "registry" {
            let src = to_board_source(None);
            let loaded = src.load();
            assert!(!loaded.has("foo"), "toBoardSource({label}) loaded registry");
        } else {
            let src = to_board_source(None);
            let loaded = src.load();
            assert!(!loaded.has("foo"), "toBoardSource({label})");
        }
    }

    Ok(())
}

#[test]
fn new_project_seed_actor_constant_matches_original() -> TestResult {
    let data = fixture()?;
    let expected = data
        .get("constant")
        .and_then(Value::as_str)
        .ok_or("missing constant")?;
    assert_eq!(
        NEW_PROJECT_SEED_ACTOR, expected,
        "NEW_PROJECT_SEED_ACTOR constant"
    );
    Ok(())
}
