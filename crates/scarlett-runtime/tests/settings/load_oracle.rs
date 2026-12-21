use std::fs;
use std::path::{Path, PathBuf};

use scarlett_runtime::settings::load_settings;
use serde_json::Value;

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/settings/fixtures/load")
}

fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\"createdAt\": \"") {
        let (head, tail) = rest.split_at(at + "\"createdAt\": \"".len());
        out.push_str(head);
        let end = tail.find('"').unwrap_or(tail.len());
        out.push_str("<ts>");
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}
fn mask_created_at(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if key == "createdAt" {
                    *child = Value::String("<ts>".to_owned());
                } else {
                    mask_created_at(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(mask_created_at),
        _ => {}
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    if !from.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        fs::copy(entry.path(), to.join(entry.file_name()))?;
    }
    Ok(())
}

fn run_case(case: &Path) -> Result<(), String> {
    let name = case
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("?")
        .to_owned();
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(case.join("expected.json")).map_err(|e| format!("{name}: {e}"))?,
    )
    .map_err(|e| format!("{name}: {e}"))?;

    let app_dir = std::env::temp_dir().join(format!(
        "scarlett-settings-oracle-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&app_dir);
    copy_dir(&case.join("input"), &app_dir).map_err(|e| format!("{name}: {e}"))?;
    let settings_path = app_dir.join("settings.json");
    let outcome = load_settings(&app_dir, &settings_path);

    let mut failures = Vec::new();
    let throws = expected["throws"] == Value::Bool(true);
    match (&outcome, throws) {
        (Err(_), true) => {}
        (Ok(settings), false) => {
            let got = Value::Object(settings.doc.clone());
            let (mut g, mut w) = (got.clone(), expected["result"].clone());
            mask_created_at(&mut g);
            mask_created_at(&mut w);
            if g != w {
                failures.push(format!("result differs:\n got  {g}\n want {w}"));
            }
            let want_path = expected["experimentalAgentSettingsPath"]
                .as_str()
                .map(str::to_owned);
            let got_path = settings
                .experimental_agent_settings_path
                .as_ref()
                .map(|p| p.replace(&*app_dir.to_string_lossy(), "<app>"));
            if got_path != want_path {
                failures.push(format!("experimental path {got_path:?} != {want_path:?}"));
            }
        }
        (Ok(_), true) => failures.push("expected throw, got Ok".to_owned()),
        (Err(e), false) => failures.push(format!("unexpected error: {e}")),
    }

    for file in ["settings.json", "auth.json"] {
        let got = fs::read_to_string(app_dir.join(file))
            .ok()
            .map(|t| normalize(&t));
        let want = expected["files"][file].as_str().map(str::to_owned);
        if got != want {
            failures.push(format!("{file} differs: got {got:?}, want {want:?}"));
        }
    }

    let _ = fs::remove_dir_all(&app_dir);
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{name}: {}", failures.join("; ")))
    }
}

#[test]
fn load_settings_matches_js_oracle() -> Result<(), String> {
    let entries = fs::read_dir(fixture_root()).map_err(|e| e.to_string())?;
    let mut cases: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    if cases.is_empty() {
        return Err("no fixtures".to_owned());
    }
    let failures: Vec<String> = cases.iter().filter_map(|c| run_case(c).err()).collect();
    if failures.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} of {} failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    ))
}
