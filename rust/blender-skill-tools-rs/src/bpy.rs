//! Blender-side program composition. Rust owns the arguments, validation and judgement; the
//! `bpy` work runs inside Blender, so each op is emitted as a Blender-side program at runtime.
//! residual: bpy is Python-only, not natively ported. The Blender-side Python in this crate
//! (PRELUDE here; BODY in env, garment and kit; programs in loop_check, bake_action, retarget)
//! is listed with line counts in rust/MAP.md ("blender-skill-tools-rs: residual Blender-side Python").

use base64::Engine;
use serde_json::Value;

/// Helpers every generated program starts with (JSON emit, mode/selection, rounding).
pub const PRELUDE: &str = r##"import json
import base64
import bpy
import bmesh
import numpy as _np
from mathutils import Vector, Matrix

def emit(data):
    print("@@JSON@@" + json.dumps(data, separators=(",", ":"), default=str), flush=True)
    return data

def object_mode():
    if bpy.context.object and bpy.context.object.mode != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")

def select_only(objs, active=None):
    bpy.ops.object.select_all(action="DESELECT")
    for o in objs:
        o.select_set(True)
    bpy.context.view_layer.objects.active = active or (objs[0] if objs else None)

def mesh_tris(ob, evaluated=True):
    me = ob.evaluated_get(bpy.context.evaluated_depsgraph_get()).to_mesh() if evaluated else ob.data
    me.calc_loop_triangles()
    return len(me.loop_triangles)
"##;

/// Compose a runnable program: prelude, the JSON arguments (base64, so no quoting issues), then `body`.
pub fn program(args: &Value, body: &str) -> String {
    let arg_b64 = base64::engine::general_purpose::STANDARD.encode(args.to_string());
    format!("{PRELUDE}\nA = json.loads(base64.b64decode('{arg_b64}').decode())\n{body}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn program_carries_arguments_and_body() {
        let p = program(&json!({"body": "Body", "zmin": 1.0}), "emit({'ok': True})");
        assert!(p.starts_with("import json"));
        assert!(p.contains("emit({'ok': True})"));
        let arg = p.split('\'').nth(1).unwrap_or_default();
        let raw = base64::engine::general_purpose::STANDARD.decode(arg).unwrap_or_default();
        let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        assert_eq!(parsed["body"], "Body");
        assert_eq!(parsed["zmin"], 1.0);
    }
}
