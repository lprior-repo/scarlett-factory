//! `env-report`: Blender version, engines, GPU, add-ons, units and scene stats. Blender reports
//! the raw facts (including the engine-probe error text); Rust parses the engine list from it.

use anyhow::Result;
use serde_json::{Map, Value};
use std::path::Path;

use crate::bpy;
use crate::runner::run_program;

/// Engine identifiers from the `TypeError` raised when assigning an unknown render engine,
/// e.g. `... not in ('BLENDER_EEVEE', 'CYCLES', ...)`. Empty when the message carries no list.
pub fn parse_engines(probe_error: &str) -> Vec<String> {
    let tail = match probe_error.rsplit_once("in (") {
        Some((_, rest)) => rest,
        None => probe_error,
    };
    tail.split(',')
        .map(|s| {
            s.trim()
                .trim_end_matches(')')
                .trim()
                .trim_matches('\'')
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Turn Blender's facts into the report: `engine_error` becomes the `engines` list.
pub fn assemble(facts: Value) -> Value {
    let Value::Object(mut map) = facts else {
        return facts;
    };
    let probe = map
        .remove("engine_error")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("ok".into(), Value::Bool(true));
    for (k, v) in map {
        out.insert(k, v);
    }
    out.insert("engines".into(), serde_json::json!(parse_engines(&probe)));
    Value::Object(out)
}

pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool) -> Result<Value> {
    let program = bpy::program(&serde_json::json!({}), BODY);
    Ok(assemble(run_program(exe, blend, user_prefs, &program)?))
}

const BODY: &str = r##"
import sys
import addon_utils

def _gpu():
    try:
        prefs = bpy.context.preferences.addons["cycles"].preferences
        prefs.refresh_devices()
        return {"backend": prefs.compute_device_type,
                "devices": sorted({d.name for d in prefs.devices if d.type != "CPU"})}
    except Exception as e:
        return {"error": str(e)}

sc = bpy.context.scene
engine_error = None
try:
    sc.render.engine = "__probe__"
except TypeError as e:
    engine_error = str(e)
us = sc.unit_settings
kinds = {}
for o in sc.objects:
    kinds[o.type] = kinds.get(o.type, 0) + 1
emit({
    "blender": bpy.app.version_string,
    "python": sys.version.split()[0],
    "background": bpy.app.background,
    "file": bpy.data.filepath or None,
    "engine_error": engine_error,
    "engine": sc.render.engine,
    "gpu": _gpu(),
    "addons_enabled": sorted(bpy.context.preferences.addons.keys()),
    "rigify_available": any(m.__name__ == "rigify" for m in addon_utils.modules()),
    "units": {"system": us.system, "scale_length": us.scale_length, "length": us.length_unit},
    "color": {"view": sc.view_settings.view_transform, "look": sc.view_settings.look,
              "display": sc.display_settings.display_device},
    "frame_range": [sc.frame_start, sc.frame_end, sc.render.fps],
    "objects": kinds,
    "data": {k: len(getattr(bpy.data, k)) for k in
             ("meshes", "materials", "images", "actions", "node_groups", "collections")},
})
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn engines_come_from_the_probe_error_list() {
        let msg =
            "enum \"__probe__\" not found in ('BLENDER_EEVEE', 'BLENDER_WORKBENCH', 'CYCLES')";
        assert_eq!(
            parse_engines(msg),
            vec!["BLENDER_EEVEE", "BLENDER_WORKBENCH", "CYCLES"]
        );
    }

    #[test]
    fn missing_probe_list_yields_no_engines() {
        assert!(parse_engines("").is_empty());
    }

    #[test]
    fn assemble_replaces_probe_error_with_engines() {
        let facts = json!({
            "blender": "5.3.0",
            "engine_error": "x not in ('CYCLES',)",
            "engine": "CYCLES",
        });
        let out = assemble(facts);
        assert_eq!(out["ok"], true);
        assert_eq!(out["engines"], json!(["CYCLES"]));
        assert!(out.get("engine_error").is_none());
        assert_eq!(out["blender"], "5.3.0");
    }
}
