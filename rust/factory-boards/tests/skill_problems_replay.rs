//! Replays `tests/fixtures/skill_problems_capture.json`, captured from the installed
//! `@mastra/factory` dist (see `rust/MAP.md`, factory-boards): the
//! `resolveLocalFactorySkillsPath` candidate order with bundled-folder exclusion, and
//! `findBoardSkillProblems` with and without a resolved local root. Each case rebuilds the
//! scripted layout under a fresh temp root and compares the port's output to the original's.

use std::collections::HashSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use factory_boards::decl::{BoardDecl, PhaseDecl, RunnerDecl};
use factory_boards::{Board, find_board_skill_problems, resolve_local_factory_skills_path};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/skill_problems_capture.json");
    Ok(serde_json::from_str(text)?)
}

fn text_of(value: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

fn opt_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn string_array(value: &Value, key: &str) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array `{key}`"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("not a string in `{key}`: {item}").into())
        })
        .collect()
}

/// A fixture path marker: `__pkg__` and `__bundled__` are the package paths recorded in the
/// capture header; any other string is relative to the replay root; null is no path.
fn case_path(
    root: &Path,
    pkg_root: &Path,
    bundled: &Path,
    marker: Option<&Value>,
) -> Result<Option<PathBuf>, Box<dyn Error>> {
    match marker {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(marker)) => match marker.as_str() {
            "__pkg__" => Ok(Some(pkg_root.to_path_buf())),
            "__bundled__" => Ok(Some(bundled.to_path_buf())),
            relative => Ok(Some(root.join(relative))),
        },
        Some(other) => Err(format!("unknown path marker {other}").into()),
    }
}

fn temp_root(test: &str) -> Result<PathBuf, Box<dyn Error>> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let root = std::env::temp_dir().join(format!("factory-skills-replay-{test}-{nanos}"));
    fs::create_dir_all(&root)?;
    Ok(root)
}

fn create_layout(root: &Path, layout: &Value) -> Result<(), Box<dyn Error>> {
    let entries = layout.as_array().ok_or("missing layout")?;
    for entry in entries {
        let path = root.join(text_of(entry, "path")?);
        match text_of(entry, "type")?.as_str() {
            "file" => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, "")?;
            }
            // `dir` and `dirfile` both create a directory; `existsSync` counts any file type.
            _ => fs::create_dir_all(&path)?,
        }
    }
    Ok(())
}

fn board_from_fixture(data: &Value) -> Result<Board, Box<dyn Error>> {
    let board = data.get("board").ok_or("missing board")?;
    let phases = board
        .get("phases")
        .and_then(Value::as_array)
        .ok_or("missing board.phases")?;
    let mut declared_phases = Vec::new();
    for phase in phases {
        let runner = phase.get("runner").map(|runner| RunnerDecl {
            context: opt_text(runner, "context"),
            skill: opt_text(runner, "skill"),
            ..RunnerDecl::default()
        });
        declared_phases.push((
            text_of(phase, "key")?,
            PhaseDecl {
                name: Some(text_of(phase, "name")?),
                kind: text_of(phase, "kind")?,
                runner,
                ..PhaseDecl::default()
            },
        ));
    }
    let decl = BoardDecl {
        id: text_of(board, "id")?,
        name: Some(text_of(board, "name")?),
        initial_phase: text_of(board, "initialPhase")?,
        phases: declared_phases,
        ..BoardDecl::default()
    };
    let board = Board::define(&decl)?;
    Ok(board)
}

#[test]
fn resolver_matches_capture() -> TestResult {
    let data = fixture()?;
    let root = temp_root("resolver")?;
    create_layout(&root, data.get("layout").ok_or("missing layout")?)?;
    let pkg_root = PathBuf::from(text_of(&data, "pkgRoot")?);
    let bundled = PathBuf::from(text_of(&data, "bundledPath")?);

    let cases = data
        .get("resolverCases")
        .and_then(Value::as_array)
        .ok_or("missing resolverCases")?;
    for case in cases {
        let name = text_of(case, "name")?;
        let base = case_path(&root, &pkg_root, &bundled, case.get("base"))?
            .ok_or_else(|| format!("resolver case {name} has no base"))?;
        let bundled_arg = case_path(&root, &pkg_root, &bundled, case.get("bundled"))?;
        let expected = case_path(&root, &pkg_root, &bundled, case.get("resolvedRoot"))?;
        let actual = resolve_local_factory_skills_path(&base, bundled_arg.as_deref());
        assert_eq!(actual, expected, "resolver case {name}");
    }
    assert_eq!(cases.len(), 7, "resolver case count");
    Ok(())
}

#[test]
fn find_matches_capture() -> TestResult {
    let data = fixture()?;
    let root = temp_root("find")?;
    create_layout(&root, data.get("layout").ok_or("missing layout")?)?;
    let pkg_root = PathBuf::from(text_of(&data, "pkgRoot")?);
    let bundled = PathBuf::from(text_of(&data, "bundledPath")?);
    let board = board_from_fixture(&data)?;
    let code_skills = string_array(&data, "codeSkills")?;
    let project_skills: HashSet<String> =
        string_array(&data, "projectSkills")?.into_iter().collect();

    let cases = data
        .get("findCases")
        .and_then(Value::as_array)
        .ok_or("missing findCases")?;
    for case in cases {
        let name = text_of(case, "name")?;
        let base = case_path(&root, &pkg_root, &bundled, case.get("base"))?
            .ok_or_else(|| format!("find case {name} has no base"))?;
        let local_root = match case.get("localSkillsPath") {
            Some(Value::String(marker)) if marker == "__resolved__" => {
                resolve_local_factory_skills_path(&base, None)
            }
            marker => case_path(&root, &pkg_root, &bundled, marker)?,
        };
        let expected = string_array(case, "problems")?;
        let actual =
            find_board_skill_problems(&board, &code_skills, local_root.as_deref(), &project_skills);
        assert_eq!(actual, expected, "find case {name}");
    }
    assert_eq!(cases.len(), 7, "find case count");
    Ok(())
}
