use std::path::Path;

use scarlett_runtime::settings::model::SettingsError;
use scarlett_runtime::settings::om_packs::{
    get_available_om_packs, resolve_auto_om_model_id, resolve_provider_om_default,
    select_preferred_om_pack, to_memory_model_id,
};
use scarlett_runtime::settings::packs::{
    ModePack, get_available_mode_packs, get_builtin_mode_pack, is_known_mode_pack_id,
    list_builtin_mode_packs, prune_unknown_mode_pack_fallbacks,
    prune_unknown_pack_account_preferences, resolve_mode_pack_fallback_chain,
};
use serde_json::{Map, Value};

#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

fn str_arg(args: &[Value], i: usize) -> Option<&str> {
    args.get(i).and_then(Value::as_str)
}

fn obj_arg(args: &[Value], i: usize) -> Map<String, Value> {
    args.get(i)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn saved_arg(args: &[Value], i: usize) -> Vec<Value> {
    args.get(i)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn packs_json(packs: &[ModePack]) -> Value {
    Value::Array(packs.iter().map(ModePack::to_json).collect())
}

fn eval(fn_name: &str, args: &[Value]) -> Result<Value, SettingsError> {
    Ok(match fn_name {
        "getBuiltinModePack" => match get_builtin_mode_pack(str_arg(args, 0).unwrap_or_default()) {
            None => Value::Null,
            Some((provider_id, pack)) => {
                let mut value = pack.to_json();
                if let Value::Object(map) = &mut value {
                    map.insert(
                        "providerId".to_owned(),
                        Value::String(provider_id.to_owned()),
                    );
                }
                value
            }
        },
        "listBuiltinModePacks" => packs_json(&list_builtin_mode_packs()),
        "getAvailableModePacks" => packs_json(&get_available_mode_packs(
            &obj_arg(args, 0),
            &saved_arg(args, 1),
        )?),
        "isKnownModePackId" => Value::Bool(is_known_mode_pack_id(
            str_arg(args, 0).unwrap_or_default(),
            &saved_arg(args, 1),
        )),
        "pruneUnknownModePackFallbacks" => Value::Object(prune_unknown_mode_pack_fallbacks(
            &obj_arg(args, 0),
            &saved_arg(args, 1),
        )),
        "pruneUnknownPackAccountPreferences" => {
            Value::Object(prune_unknown_pack_account_preferences(
                &obj_arg(args, 0),
                &saved_arg(args, 1),
                &obj_arg(args, 2),
            ))
        }
        "resolveModePackFallbackChain" => Value::Array(
            resolve_mode_pack_fallback_chain(
                &obj_arg(args, 0),
                str_arg(args, 1).unwrap_or_default(),
                &saved_arg(args, 2),
            )
            .into_iter()
            .map(Value::String)
            .collect(),
        ),
        "getAvailableOmPacks" => Value::Array(
            get_available_om_packs(&obj_arg(args, 0))
                .iter()
                .map(|c| c.to_json())
                .collect(),
        ),
        "selectPreferredOMPack" => select_preferred_om_pack(&obj_arg(args, 0), str_arg(args, 1))
            .map_or(Value::Null, |choice| choice.to_json()),
        "resolveProviderOMDefault" => {
            resolve_provider_om_default(str_arg(args, 0).unwrap_or_default(), str_arg(args, 1))
                .to_json()
        }
        "toMemoryModelId" => {
            Value::String(to_memory_model_id(str_arg(args, 0).unwrap_or_default()).to_owned())
        }
        "resolveAutoOMModelId" => {
            let google = obj_arg(args, 1).get("google") == Some(&Value::Bool(true));
            Value::String(resolve_auto_om_model_id(str_arg(args, 0), Some(google)))
        }
        other => Value::String(format!("unknown vector function {other}")),
    })
}

#[test]
fn replays_pack_vectors() -> Result<(), String> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/settings/fixtures/packs/vectors.yaml");
    let cases: Vec<Value> = fixture_yaml::read(&path)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if cases.is_empty() {
        return Err("no pack vectors".to_owned());
    }
    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let fn_name = case["fn"].as_str().unwrap_or_default();
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let matches = match (&case["expected"], eval(fn_name, &args)) {
            (expected, Ok(value)) => expected.get("value") == Some(&value),
            (expected, Err(SettingsError::TypeError(_))) => expected["throws"] == "TypeError",
            (_, Err(_)) => false,
        };
        if !matches {
            failures.push(format!(
                "#{index} {fn_name} {}: expected {}",
                Value::Array(args),
                case["expected"]
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} of {} pack vectors differ:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        ))
    }
}
