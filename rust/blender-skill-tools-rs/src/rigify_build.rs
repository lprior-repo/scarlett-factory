//! `rigify-build`: add and fit a Rigify metarig, remove its face, generate the control rig and build
//! an engine-ready game skeleton (`GAME_<rig>`). Rust owns the step selection, argument checks and
//! the report shape; Blender runs the Rigify and bone operations.
//!
//! Residual: the metarig, generation and game-skeleton construction (`BODY`) are Blender-side Python.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::bpy;
use crate::runner::run_program;

/// Metarig type -> Blender `bpy.ops.object` operator that adds it.
pub const ADD_OPS: [(&str, &str); 8] = [
    ("basic_human", "armature_basic_human_metarig_add"),
    ("human", "armature_human_metarig_add"),
    ("basic_quadruped", "armature_basic_quadruped_metarig_add"),
    ("horse", "armature_horse_metarig_add"),
    ("wolf", "armature_wolf_metarig_add"),
    ("cat", "armature_cat_metarig_add"),
    ("bird", "armature_bird_metarig_add"),
    ("shark", "armature_shark_metarig_add"),
];

#[derive(Debug, Clone, Args)]
pub struct RigifyBuildArgs {
    /// Add a metarig: basic_human, human, basic_quadruped, horse, wolf, cat, bird or shark.
    #[arg(long, value_parser = add_types())]
    pub add: Option<String>,
    /// Existing metarig object (instead of --add).
    #[arg(long)]
    pub metarig: Option<String>,
    /// Mesh to scale and centre the metarig to (joint placement is still manual).
    #[arg(long)]
    pub fit: Option<String>,
    /// Remove the face rig from the metarig (games: use shape keys or a light face rig).
    #[arg(long)]
    pub no_face: bool,
    /// Generate the control rig from the metarig.
    #[arg(long)]
    pub generate: bool,
    /// Build GAME_<rig>: root + DEF bones, constrained to the control rig; re-targets skinned meshes.
    #[arg(long)]
    pub game_skeleton: bool,
    /// Existing generated rig for --game-skeleton (default: the one --generate made).
    #[arg(long)]
    pub rig: Option<String>,
    /// Keep the DEF- prefix on game-skeleton bones and vertex groups.
    #[arg(long)]
    pub keep_prefix: bool,
    /// Save the .blend here after building (default: not saved).
    #[arg(long)]
    pub save: Option<PathBuf>,
}

fn add_types() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(ADD_OPS.iter().map(|(k, _)| *k))
}

impl RigifyBuildArgs {
    pub fn validate(&self) -> Result<()> {
        if self.generate && self.add.is_none() && self.metarig.is_none() {
            bail!("--generate needs --metarig or --add");
        }
        if self.no_face && self.add.is_none() && self.metarig.is_none() {
            bail!("--no-face needs --metarig or --add");
        }
        if self.game_skeleton && self.rig.is_none() && !self.generate {
            bail!("--game-skeleton needs --rig or --generate");
        }
        Ok(())
    }

    fn program_args(&self, blend: Option<&Path>) -> Result<Value> {
        let add_op = self
            .add
            .as_deref()
            .and_then(|a| ADD_OPS.iter().find(|(k, _)| *k == a).map(|(_, op)| *op));
        Ok(json!({
            "add": self.add,
            "add_op": add_op,
            "metarig": self.metarig,
            "fit": self.fit,
            "no_face": self.no_face,
            "generate": self.generate,
            "game_skel": self.game_skeleton,
            "rig": self.rig,
            "strip_prefix": !self.keep_prefix,
            "save": match &self.save {
                Some(p) => Value::String(bpy::abspath(&p.display().to_string(), blend)?.display().to_string()),
                None => Value::Null,
            },
        }))
    }
}

pub fn run(
    exe: &Path,
    blend: Option<&Path>,
    user_prefs: bool,
    args: &RigifyBuildArgs,
) -> Result<Value> {
    let program = bpy::program(&args.program_args(blend)?, BODY);
    run_program(exe, blend, user_prefs, &program)
}

const BODY: &str = r##"
import addon_utils


def _ensure_rigify():
    if "rigify" not in bpy.context.preferences.addons:
        addon_utils.enable("rigify", default_set=True, persistent=False)


def _bounds(ob):
    bpy.context.view_layer.update()
    pts = [ob.matrix_world @ Vector(c) for c in ob.bound_box]
    lo = Vector((min(p.x for p in pts), min(p.y for p in pts), min(p.z for p in pts)))
    hi = Vector((max(p.x for p in pts), max(p.y for p in pts), max(p.z for p in pts)))
    return lo, hi


def _fit(meta, mesh):
    lo, hi = _bounds(mesh)
    ml, mh = _bounds(meta)
    s = (hi.z - lo.z) / max(mh.z - ml.z, 1e-6)
    meta.scale = (s, s, s)
    bpy.context.view_layer.update()
    ml, mh = _bounds(meta)
    meta.location += Vector(((lo.x + hi.x) / 2 - (ml.x + mh.x) / 2, (lo.y + hi.y) / 2 - (ml.y + mh.y) / 2,
                             lo.z - ml.z))
    select_only([meta])
    bpy.ops.object.transform_apply(location=False, rotation=True, scale=True)
    return round(s, 4)


def _remove_face(meta):
    select_only([meta])
    bpy.ops.object.mode_set(mode="EDIT")
    eb = meta.data.edit_bones
    face = eb.get("face")
    n = 0
    if face:
        for b in [face] + list(face.children_recursive):
            eb.remove(b)
            n += 1
    bpy.ops.object.mode_set(mode="OBJECT")
    return n


def _generate(meta):
    _ensure_rigify()
    select_only([meta])
    res = bpy.ops.pose.rigify_generate()
    if res != {"FINISHED"}:
        raise RuntimeError("rigify_generate failed (check metarig bone types / Rigify messages)")
    return meta.data.rigify_target_rig


def game_skeleton(rig, strip=True):
    """root + DEF bones with DEF-only parenting, constrained to the control rig."""
    name = f"GAME_{rig.name}"
    old = bpy.data.objects.get(name)
    if old:
        bpy.data.objects.remove(old)
    arm = bpy.data.armatures.new(name)
    gs = bpy.data.objects.new(name, arm)
    for c in rig.users_collection:
        c.objects.link(gs)
    gs.matrix_world = rig.matrix_world
    defs = [b for b in rig.data.bones if b.use_deform]
    names = {b.name for b in defs}

    def deform_parent(b):
        p = b.parent
        while p:
            if p.name in names and p.name != b.name:
                return p.name
            cand = "DEF-" + p.name[4:] if p.name.startswith(("ORG-", "MCH-")) else None
            if cand in names and cand != b.name:
                return cand
            p = p.parent
        return None

    new = (lambda n: n[4:] if strip and n.startswith("DEF-") else n)
    select_only([gs])
    bpy.ops.object.mode_set(mode="EDIT")
    eb = arm.edit_bones
    root = eb.new("root")
    root.head, root.tail = (0, 0, 0), (0, 0.1 * max(rig.dimensions.z, 0.1), 0)
    root.use_deform = False
    for b in defs:
        e = eb.new(new(b.name))
        e.head, e.tail = b.head_local, b.tail_local
        e.matrix = b.matrix_local
        e.use_deform = True
    for b in defs:
        e = eb[new(b.name)]
        par = deform_parent(b)
        e.parent = eb[new(par)] if par else root
        e.use_connect = False
    bpy.ops.object.mode_set(mode="OBJECT")
    for b in defs:
        c = gs.pose.bones[new(b.name)].constraints.new("COPY_TRANSFORMS")
        c.target, c.subtarget = rig, b.name
    rc = gs.pose.bones["root"].constraints.new("COPY_TRANSFORMS")
    rc.target, rc.subtarget = rig, "root" if "root" in rig.pose.bones else ""
    # re-target skinned meshes
    moved = []
    for ob in bpy.data.objects:
        for m in ob.modifiers:
            if m.type == "ARMATURE" and m.object == rig:
                m.object = gs
                if strip:
                    for g in ob.vertex_groups:
                        if g.name.startswith("DEF-"):
                            g.name = g.name[4:]
                if ob.parent == rig:
                    mw = ob.matrix_world.copy()
                    ob.parent = gs
                    ob.matrix_world = mw
                moved.append(ob.name)
    return gs, len(defs), moved


object_mode()
_ensure_rigify()
out = {"ok": True}
meta = bpy.data.objects[A["metarig"]] if A["metarig"] else None
if A["add"]:
    getattr(bpy.ops.object, A["add_op"])()
    meta = bpy.context.view_layer.objects.active
    meta.name = f"META_{A['fit']}" if A["fit"] else "metarig"
    out["metarig"] = meta.name
if A["fit"] and meta:
    out["fit_scale"] = _fit(meta, bpy.data.objects[A["fit"]])
if A["no_face"] and meta:
    out["face_bones_removed"] = _remove_face(meta)
rig = A["rig"]
if A["generate"]:
    r = _generate(meta)
    r.name = f"RIG_{A['fit']}" if A["fit"] else r.name
    meta.hide_set(True)
    out["rig"] = r.name
    out["bones"] = len(r.data.bones)
    out["deform_bones"] = sum(b.use_deform for b in r.data.bones)
    rig = r.name
if A["game_skel"]:
    gs, n, moved = game_skeleton(bpy.data.objects[rig], A["strip_prefix"])
    out["game_skeleton"] = {"name": gs.name, "bones": n + 1, "retargeted_meshes": moved}
if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    out["saved"] = A["save"]
emit(out)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> RigifyBuildArgs {
        RigifyBuildArgs {
            add: None,
            metarig: None,
            fit: None,
            no_face: false,
            generate: false,
            game_skeleton: false,
            rig: None,
            keep_prefix: false,
            save: None,
        }
    }

    #[test]
    fn generate_needs_a_metarig_source() {
        assert!(
            RigifyBuildArgs {
                generate: true,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            RigifyBuildArgs {
                generate: true,
                add: Some("cat".into()),
                ..args()
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn game_skeleton_needs_a_rig_source() {
        assert!(
            RigifyBuildArgs {
                game_skeleton: true,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            RigifyBuildArgs {
                game_skeleton: true,
                rig: Some("RIG".into()),
                ..args()
            }
            .validate()
            .is_ok()
        );
        assert!(
            RigifyBuildArgs {
                game_skeleton: true,
                generate: true,
                metarig: Some("META".into()),
                ..args()
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn no_face_needs_a_metarig_source() {
        assert!(
            RigifyBuildArgs {
                no_face: true,
                ..args()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn add_type_maps_to_its_operator() -> Result<()> {
        let v = RigifyBuildArgs {
            add: Some("basic_human".into()),
            ..args()
        }
        .program_args(None)?;
        assert_eq!(v["add_op"], "armature_basic_human_metarig_add");
        assert!(v["save"].is_null());
        Ok(())
    }

    #[test]
    fn keep_prefix_turns_off_prefix_stripping() -> Result<()> {
        assert_eq!(args().program_args(None)?["strip_prefix"], true);
        assert_eq!(
            RigifyBuildArgs {
                keep_prefix: true,
                ..args()
            }
            .program_args(None)?["strip_prefix"],
            false
        );
        Ok(())
    }
}
