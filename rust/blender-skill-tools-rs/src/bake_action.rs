//! `bake-action`: bake control-rig clips onto an export skeleton (visual keying), one action per
//! clip, optional root motion, cleaned curves and muted NLA tracks. Also lists the file's actions
//! (`--list`) and unmutes a target's constraints (`--follow`). Rust validates the request and
//! runs the Blender-side program; Blender does the `bpy` work.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::Path;

use crate::bpy;
use crate::runner::run_program;

#[derive(Debug, Clone, Args)]
pub struct BakeArgs {
    /// List the file's actions instead of baking.
    #[arg(long)]
    pub list: bool,
    /// Control rig to read from (animated). Required unless --list or --follow.
    #[arg(long)]
    pub source: Option<String>,
    /// Export skeleton to bake onto. `--source X --target X` bakes keys onto the same rig.
    #[arg(long)]
    pub target: Option<String>,
    /// Clip actions to bake (default: the source's active and fake-user actions).
    #[arg(long, num_args = 1..)]
    pub actions: Vec<String>,
    /// Let the target root carry the hips' horizontal (xy) or full (xyz) motion.
    #[arg(long, value_parser = ["xy", "xyz"])]
    pub root_motion: Option<String>,
    /// Hips bone name (default: first child of the root).
    #[arg(long)]
    pub hips: Option<String>,
    /// Frame step when sampling.
    #[arg(long, default_value_t = 1)]
    pub step: i64,
    /// Keep the raw baked curves (skip clean-up).
    #[arg(long)]
    pub no_clean: bool,
    /// Unmute the target's constraints and clear its action (drive it from the control rig again).
    #[arg(long)]
    pub follow: bool,
    /// Save the .blend to this path after running.
    #[arg(long)]
    pub save: Option<String>,
}

impl BakeArgs {
    /// Rejects requests that cannot run before Blender is launched.
    pub fn validate(&self) -> Result<()> {
        if self.step < 1 {
            bail!("--step must be at least 1, got {}", self.step);
        }
        if self.list {
            return Ok(());
        }
        if self.target.is_none() {
            bail!("--target is required");
        }
        if !self.follow && self.source.is_none() {
            bail!("--source is required (or pass --follow or --list)");
        }
        Ok(())
    }

    /// The JSON the Blender-side program reads as `A`.
    pub fn program_args(&self) -> Value {
        json!({
            "list": self.list,
            "source": self.source,
            "target": self.target,
            "actions": self.actions,
            "root_motion": self.root_motion,
            "hips": self.hips,
            "step": self.step,
            "clean": !self.no_clean,
            "follow": self.follow,
            "save": self.save,
        })
    }
}

/// Run the bake (or list/follow) in Blender and return what it emitted.
pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool, args: &BakeArgs) -> Result<Value> {
    args.validate()?;
    let program = bpy::program(&args.program_args(), &format!("{HELPERS}{MAIN}"));
    run_program(exe, blend, user_prefs, &program)
}

/// Blender-side helpers: list, assignment, constraint mute and root-motion transfer.
const HELPERS: &str = r##"
object_mode()
from bpy_extras import anim_utils
from mathutils import Matrix, Vector

def list_actions():
    out = []
    for a in bpy.data.actions:
        cbs = [cb for layer in a.layers for strip in layer.strips for cb in strip.channelbags]
        out.append({"name": a.name, "range": [round(a.frame_range[0], 2), round(a.frame_range[1], 2)],
                    "slots": [f"{s.target_id_type}:{s.name_display}" for s in a.slots],
                    "fcurves": sum(len(cb.fcurves) for cb in cbs), "users": a.users,
                    "fake_user": a.use_fake_user, "cyclic": a.use_cyclic})
    return out

def assign(ob, act):
    ob.animation_data_create()
    ob.animation_data.action = act
    if ob.animation_data.action_slot is None:
        slot = next(iter(ob.animation_data.action_suitable_slots), None) or act.slots.new(
            id_type="OBJECT", name=ob.name)
        ob.animation_data.action_slot = slot

def mute(ob, state):
    for pb in ob.pose.bones:
        for c in pb.constraints:
            c.mute = state

def root_motion(tgt, act, frames, hips, axes):
    root = next((b for b in tgt.pose.bones if b.parent is None), None)
    hp = tgt.pose.bones.get(hips) if hips else None
    if hp is None:
        hp = next((b for b in root.children), None) if root else None
    if root is None or hp is None or root == hp:
        return "skipped (need root bone with a hips child)"
    assign(tgt, act)
    sc = bpy.context.scene
    samples = []
    for f in frames:
        sc.frame_set(f)
        samples.append((f, hp.matrix.copy()))
    start = None
    for f, m_h in samples:
        sc.frame_set(f)
        p = m_h.translation.copy()
        if start is None:
            start = p.copy()
        d = p - start
        delta = Vector((d.x, d.y, d.z if axes == "xyz" else 0.0))
        root.matrix = Matrix.Translation(delta) @ root.bone.matrix_local
        bpy.context.view_layer.update()
        hp.matrix = m_h
        bpy.context.view_layer.update()
        root.keyframe_insert("location", frame=f)
        hp.keyframe_insert("location", frame=f)
    return f"{root.name} carries {axes} motion from {hp.name}"
"##;

/// Blender-side main: list, follow, or bake each clip; then optional save and a single result line.
const MAIN: &str = r##"
def run(A):
    if A["list"]:
        return {"actions": list_actions()}
    tgt = bpy.data.objects[A["target"]]
    if A["follow"]:
        mute(tgt, False)
        if tgt.animation_data:
            tgt.animation_data.action = None
        return {"following": True}
    src = bpy.data.objects[A["source"]]
    same = src == tgt
    if A["actions"]:
        acts = [bpy.data.actions[a] for a in A["actions"]]
    else:
        acts = [a for a in bpy.data.actions
                if any(s.target_id_type == "OBJECT" for s in a.slots)
                and not a.name.startswith(("QA_", f"{tgt.name}|"))
                and (src.animation_data and (a == src.animation_data.action or a.use_fake_user or a.users))]
    if not acts:
        raise ValueError("no actions to bake (assign/fake-user them, or pass --actions)")
    opts = anim_utils.BakeOptions(only_selected=False, do_pose=True, do_object=False, do_visual_keying=True,
                                  do_constraint_clear=same, do_parents_clear=False, do_clean=A["clean"],
                                  do_location=True, do_rotation=True, do_scale=True, do_bbone=False,
                                  do_custom_props=False)
    prev = src.animation_data.action if src.animation_data else None
    baked = []
    tgt.animation_data_create()
    for a in acts:
        assign(src, a)
        f0, f1 = int(round(a.frame_range[0])), int(round(a.frame_range[1]))
        frames = range(f0, f1 + 1, A["step"])
        if not same:
            mute(tgt, False)
        name = a.name if same else f"{tgt.name}|{a.name}"
        old = bpy.data.actions.get(name)
        if old and old != a:
            bpy.data.actions.remove(old)
        new = a if same else bpy.data.actions.new(name)
        new.use_fake_user = True
        if not same:
            assign(tgt, new)
        anim_utils.bake_action(tgt, action=new, frames=frames, bake_options=opts)
        rec = {"clip": a.name, "action": new.name, "frames": [f0, f1]}
        if A["root_motion"] and not same:
            mute(tgt, True)
            rec["root_motion"] = root_motion(tgt, new, frames, A["hips"], A["root_motion"])
        new.use_cyclic = a.use_cyclic
        baked.append(rec)
    if not same:
        mute(tgt, True)
        ad = tgt.animation_data
        for t in [t for t in ad.nla_tracks if t.name.startswith("CLIP_")]:
            ad.nla_tracks.remove(t)
        for rec in baked:
            act = bpy.data.actions[rec["action"]]
            tr = ad.nla_tracks.new()
            tr.name = f"CLIP_{rec['clip']}"
            st = tr.strips.new(rec["clip"], int(act.frame_range[0]), act)
            tr.mute = True
            st.name = rec["clip"]
        ad.action = bpy.data.actions[baked[0]["action"]]
    if prev is not None:
        assign(src, prev)
    return {"baked": baked, "target_constraints_muted": not same}

try:
    result = {"ok": True, **run(A)}
    if A["save"]:
        bpy.ops.wm.save_as_mainfile(filepath=bpy.path.abspath(A["save"]))
        result["saved"] = A["save"]
    emit(result)
except Exception as e:
    emit({"ok": False, "error": f"{type(e).__name__}: {e}"})
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> BakeArgs {
        BakeArgs {
            list: false,
            source: Some("RIG_Body".into()),
            target: Some("GAME_RIG_Body".into()),
            actions: vec![],
            root_motion: None,
            hips: None,
            step: 1,
            no_clean: false,
            follow: false,
            save: None,
        }
    }

    #[test]
    fn rejects_non_positive_step() {
        assert!(BakeArgs { step: 0, ..args() }.validate().is_err());
    }

    #[test]
    fn bake_needs_source_and_target_but_list_does_not() {
        assert!(
            BakeArgs {
                target: None,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            BakeArgs {
                source: None,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            BakeArgs {
                list: true,
                target: None,
                source: None,
                ..args()
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn follow_needs_only_target() {
        assert!(
            BakeArgs {
                follow: true,
                source: None,
                ..args()
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn no_clean_flag_inverts_to_clean_false() {
        assert_eq!(args().program_args()["clean"], true);
        assert_eq!(
            BakeArgs {
                no_clean: true,
                ..args()
            }
            .program_args()["clean"],
            false
        );
    }
}
