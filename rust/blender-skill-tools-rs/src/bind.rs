//! `bind-mesh`: skin meshes to an armature (automatic, proxy, envelope or group-only weights),
//! then clean the weights for engine export. Blender does the weighting; Rust owns the argument
//! checks, the output path and the report shape.
//!
//! Residual: the weighting, proxy remesh and cleanup (`BODY`, `CLEANUP`) are Blender-side Python.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::bpy;
use crate::runner::run_program;

pub const METHODS: [&str; 4] = ["auto", "proxy", "envelope", "empty"];

#[derive(Debug, Clone, Args)]
pub struct BindArgs {
    /// Armature object name.
    #[arg(long)]
    pub armature: String,
    /// Mesh object names (default: selected meshes, else all visible meshes).
    #[arg(long, num_args = 1..)]
    pub meshes: Vec<String>,
    /// auto (bone heat, falls back to proxy), proxy, envelope, or empty (groups only).
    #[arg(long, default_value = "auto", value_parser = METHODS)]
    pub method: String,
    /// Maximum bone influences per vertex after cleanup.
    #[arg(long, default_value_t = 4)]
    pub limit: u32,
    /// Remove weights below this value during cleanup.
    #[arg(long, default_value_t = 0.01)]
    pub clean: f64,
    /// Save the .blend here after binding (default: not saved).
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl BindArgs {
    pub fn validate(&self) -> Result<()> {
        if self.limit == 0 {
            bail!("--limit must be at least 1");
        }
        if !(self.clean >= 0.0 && self.clean.is_finite()) {
            bail!("--clean must be a finite value >= 0");
        }
        Ok(())
    }

    fn program_args(&self, blend: Option<&Path>) -> Result<Value> {
        Ok(json!({
            "armature": self.armature,
            "meshes": self.meshes,
            "method": self.method,
            "limit": self.limit,
            "clean": self.clean,
            "save": match &self.save {
                Some(p) => Value::String(bpy::abspath(&p.display().to_string(), blend)?.display().to_string()),
                None => Value::Null,
            },
        }))
    }
}

pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool, args: &BindArgs) -> Result<Value> {
    let program = bpy::program(&args.program_args(blend)?, &format!("{CLEANUP}\n{BODY}"));
    run_program(exe, blend, user_prefs, &program)
}

/// Weight cleanup shared with `rig-check --fix`: clean, limit influences, normalise.
pub const CLEANUP: &str = r##"
def _ctx(ob):
    return bpy.context.temp_override(object=ob, active_object=ob, selected_objects=[ob],
                                     selected_editable_objects=[ob])


def objects(names=None, types=("MESH",)):
    if names:
        missing = [n for n in names if n not in bpy.data.objects]
        if missing:
            raise KeyError(f"objects not found: {missing}")
        return [bpy.data.objects[n] for n in names]
    pool = [o for o in bpy.context.scene.objects if not types or o.type in types]
    sel = [o for o in pool if o.select_get()]
    return sel or [o for o in pool if o.visible_get()]


def unweighted(me_ob, arm):
    deform = {b.name for b in arm.data.bones if b.use_deform}
    gi = {g.index for g in me_ob.vertex_groups if g.name in deform}
    return sum(1 for v in me_ob.data.vertices if not any(g.group in gi and g.weight > 1e-4 for g in v.groups))


def cleanup(ob, limit=4, clean=0.01):
    if not ob.vertex_groups:
        return
    with _ctx(ob):
        bpy.ops.object.vertex_group_clean(group_select_mode="ALL", limit=clean, keep_single=True)
        bpy.ops.object.vertex_group_limit_total(group_select_mode="ALL", limit=limit)
        bpy.ops.object.vertex_group_normalize_all(group_select_mode="ALL", lock_active=False)
"##;

/// Binding flow: parent with the chosen method, proxy-weight fallback, cleanup, report.
const BODY: &str = r##"
def _parent(meshes, arm, kind):
    select_only(meshes + [arm], active=arm)
    return bpy.ops.object.parent_set(type=kind, keep_transform=True)


def _proxy_weights(ob, arm):
    proxy = ob.copy()
    proxy.data = ob.data.copy()
    proxy.modifiers.clear()
    proxy.vertex_groups.clear()
    proxy.parent = None
    proxy.matrix_world = ob.matrix_world
    bpy.context.scene.collection.objects.link(proxy)
    bpy.context.view_layer.update()
    proxy.data.remesh_voxel_size = max(ob.dimensions) / 150
    with _ctx(proxy):
        bpy.ops.object.voxel_remesh()
    _parent([proxy], arm, "ARMATURE_AUTO")
    ob.vertex_groups.clear()
    dt = ob.modifiers.new("WeightTransfer", "DATA_TRANSFER")
    dt.object = proxy
    dt.use_vert_data = True
    dt.data_types_verts = {"VGROUP_WEIGHTS"}
    dt.vert_mapping = "POLYINTERP_NEAREST"
    dt.layers_vgroup_select_src = "ALL"
    dt.layers_vgroup_select_dst = "NAME"
    with _ctx(ob):
        bpy.ops.object.datalayout_transfer(modifier=dt.name)
        bpy.ops.object.modifier_move_to_index(modifier=dt.name, index=0)
        bpy.ops.object.modifier_apply(modifier=dt.name)
    bpy.data.objects.remove(proxy)


object_mode()
method, limit, clean = A["method"], A["limit"], A["clean"]
arm = bpy.data.objects[A["armature"]]
obs = objects(A["meshes"] or None)
for ob in obs:  # clean slate: remove previous armature mods / parent
    for m in [m for m in ob.modifiers if m.type == "ARMATURE"]:
        ob.modifiers.remove(m)
report = {}
if method in ("auto", "envelope", "empty"):
    kind = {"auto": "ARMATURE_AUTO", "envelope": "ARMATURE_ENVELOPE", "empty": "ARMATURE_NAME"}[method]
    _parent(obs, arm, kind)
for ob in obs:
    used = method
    if method == "proxy" or (method == "auto" and unweighted(ob, arm) > 0.02 * len(ob.data.vertices)):
        used = "proxy"
        _proxy_weights(ob, arm)
        if not any(m.type == "ARMATURE" for m in ob.modifiers):
            _parent([ob], arm, "ARMATURE_NAME")
    if method != "empty":
        cleanup(ob, limit, clean)
    mx = max((sum(1 for g in v.groups if g.weight > 1e-4) for v in ob.data.vertices), default=0)
    report[ob.name] = {"method": used, "groups": len(ob.vertex_groups),
                       "unweighted_verts": unweighted(ob, arm), "max_influences": mx}
select_only([arm])
result = {"ok": True, "armature": arm.name, "meshes": report}
if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    result["saved"] = A["save"]
emit(result)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> BindArgs {
        BindArgs {
            armature: "RIG".into(),
            meshes: vec![],
            method: "auto".into(),
            limit: 4,
            clean: 0.01,
            save: None,
        }
    }

    #[test]
    fn validate_rejects_zero_influence_limit() {
        let a = BindArgs { limit: 0, ..args() };
        assert!(a.validate().is_err());
    }

    #[test]
    fn validate_rejects_negative_or_nan_clean_threshold() {
        assert!(
            BindArgs {
                clean: -0.1,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            BindArgs {
                clean: f64::NAN,
                ..args()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn relative_save_resolves_against_blend_directory() -> Result<()> {
        let a = BindArgs {
            save: Some(PathBuf::from("//out.blend")),
            ..args()
        };
        let v = a.program_args(Some(Path::new("/proj/a.blend")))?;
        assert_eq!(v["save"], "/proj/out.blend");
        Ok(())
    }

    #[test]
    fn absent_save_is_null() -> Result<()> {
        assert!(args().program_args(None)?["save"].is_null());
        Ok(())
    }
}
