use std::path::Path;

use scarlett_runtime::settings::model::{Settings, SettingsError};
use scarlett_runtime::settings::pack_activation::{
    ModePackArg, activate_mode_pack_in_settings, list_resolvable_mode_packs,
    list_valid_mode_pack_ids, resolve_mode_pack_arg, resolve_pack_selection,
};
use serde_json::{Map, Value};

#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

fn settings_for(fixtures: &Value, name: &str) -> Settings {
    Settings {
        doc: fixtures["settings"][name]
            .as_object()
            .cloned()
            .unwrap_or_default(),
        experimental_agent_settings_path: None,
        loaded_signals: None,
    }
}

fn str_arg(args: &[Value], i: usize) -> &str {
    args.get(i).and_then(Value::as_str).unwrap_or_default()
}

fn packs_json(settings: &Settings) -> Result<Value, SettingsError> {
    let packs = list_resolvable_mode_packs(settings)?;
    Ok(Value::Array(
        packs.iter().map(|pack| pack.to_json()).collect(),
    ))
}

fn eval(fn_name: &str, settings: &Settings, args: &[Value]) -> Result<Value, SettingsError> {
    Ok(match fn_name {
        "listResolvableModePacks" => packs_json(settings)?,
        "listValidModePackIds" => Value::Array(
            list_valid_mode_pack_ids(settings)?
                .into_iter()
                .map(Value::String)
                .collect(),
        ),
        "resolveModePackArg" => {
            let mut out = Map::new();
            match resolve_mode_pack_arg(settings, str_arg(args, 0))? {
                ModePackArg::Resolved(pack_id) => {
                    out.insert("packId".to_owned(), Value::String(pack_id));
                }
                ModePackArg::Unknown(error) => {
                    out.insert("error".to_owned(), Value::String(error));
                }
            }
            Value::Object(out)
        }
        "resolvePackSelection" => {
            match resolve_pack_selection(settings, str_arg(args, 0), str_arg(args, 1))? {
                None => Value::Null,
                Some(selection) => selection.to_json(),
            }
        }
        "activateModePackInSettings" => {
            let mut mutated = settings.clone();
            activate_mode_pack_in_settings(&mut mutated, str_arg(args, 0))?;
            Value::Object(mutated.doc)
        }
        _ => Value::Null,
    })
}

#[test]
fn pack_activation_matches_js_oracle() -> Result<(), String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/settings/fixtures/pack_activation/vectors.yaml");
    let fixtures: Value = fixture_yaml::read(&path).map_err(|e| e.to_string())?;
    let cases = fixtures["cases"].as_array().ok_or("cases missing")?;
    if cases.is_empty() {
        return Err("no pack activation cases".to_owned());
    }

    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let fn_name = case["fn"].as_str().unwrap_or_default();
        let name = case["settings"].as_str().unwrap_or_default();
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let settings = settings_for(&fixtures, name);
        let matches = match (&case["expected"], eval(fn_name, &settings, &args)) {
            (expected, Ok(value)) => expected.get("value") == Some(&value),
            (expected, Err(SettingsError::TypeError(_))) => expected["throws"] == "TypeError",
            (_, Err(_)) => false,
        };
        if !matches {
            failures.push(format!(
                "#{index} {fn_name} [{name}] {}: expected {}",
                Value::Array(args),
                case["expected"]
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} of {} cases failed:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        ))
    }
}
