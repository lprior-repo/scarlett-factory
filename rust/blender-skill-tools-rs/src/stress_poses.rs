//! `stress-poses`: key a `QA_Stress` action of extreme poses (arms, elbows, legs, knees, spine,
//! head) to review deformation. Rust owns the pose table, bone-role patterns, argument checks and
//! the report; Blender finds the bones and rotates them about world axes.
//!
//! Residual: bone lookup, rotation and keying (`BODY`) are Blender-side Python.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::bpy;
use crate::runner::run_program;

/// Bone role -> name pattern, tried against the bone name with side suffixes and DEF-/ORG-/MCH- stripped.
/// Order is not preference: the Blender side prefers `_fk` controls, then DEF bones, then shorter names.
pub const ROLES: [(&str, &str); 6] = [
    (
        "upper_arm",
        r"^(upper_arm_fk|upper_arm|upperarm|arm|leftarm|rightarm|(left|right)upperarm|mixamorig:(left|right)arm)",
    ),
    (
        "forearm",
        r"^(forearm_fk|forearm|lowerarm|(left|right)lowerarm|(left|right)forearm|mixamorig:(left|right)forearm)",
    ),
    (
        "thigh",
        r"^(thigh_fk|thigh|upperleg|upleg|(left|right)upperleg|(left|right)upleg|mixamorig:(left|right)upleg)",
    ),
    (
        "shin",
        r"^(shin_fk|shin|calf|lowerleg|leg|(left|right)lowerleg|(left|right)leg|mixamorig:(left|right)leg)",
    ),
    (
        "spine",
        r"^(torso|spine_fk\.001|spine\.002|spine_02|spine2|uppertorso|mixamorig:spine1)$",
    ),
    ("head", r"^(head|mixamorig:head)$"),
];

/// One bone rotation: role, side (`L`/`R`, or none for centre bones), world axis, degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rotation {
    pub role: &'static str,
    pub side: Option<&'static str>,
    pub axis: [f64; 3],
    pub deg: f64,
}

/// Frame -> rotations. The character faces -Y with Z up; L is +X.
pub const POSES: [(u32, &[Rotation]); 6] = [
    (1, &[]),
    (
        10,
        &[
            Rotation {
                role: "upper_arm",
                side: Some("L"),
                axis: [0.0, 1.0, 0.0],
                deg: -70.0,
            },
            Rotation {
                role: "upper_arm",
                side: Some("R"),
                axis: [0.0, 1.0, 0.0],
                deg: 70.0,
            },
        ],
    ),
    (
        20,
        &[
            Rotation {
                role: "upper_arm",
                side: Some("L"),
                axis: [0.0, 0.0, 1.0],
                deg: -60.0,
            },
            Rotation {
                role: "upper_arm",
                side: Some("R"),
                axis: [0.0, 0.0, 1.0],
                deg: 60.0,
            },
            Rotation {
                role: "forearm",
                side: Some("L"),
                axis: [0.0, 0.0, 1.0],
                deg: -130.0,
            },
            Rotation {
                role: "forearm",
                side: Some("R"),
                axis: [0.0, 0.0, 1.0],
                deg: 130.0,
            },
        ],
    ),
    (
        30,
        &[
            Rotation {
                role: "thigh",
                side: Some("L"),
                axis: [1.0, 0.0, 0.0],
                deg: -90.0,
            },
            Rotation {
                role: "shin",
                side: Some("L"),
                axis: [1.0, 0.0, 0.0],
                deg: 120.0,
            },
        ],
    ),
    (
        40,
        &[
            Rotation {
                role: "thigh",
                side: Some("L"),
                axis: [1.0, 0.0, 0.0],
                deg: -100.0,
            },
            Rotation {
                role: "thigh",
                side: Some("R"),
                axis: [1.0, 0.0, 0.0],
                deg: -100.0,
            },
            Rotation {
                role: "shin",
                side: Some("L"),
                axis: [1.0, 0.0, 0.0],
                deg: 130.0,
            },
            Rotation {
                role: "shin",
                side: Some("R"),
                axis: [1.0, 0.0, 0.0],
                deg: 130.0,
            },
        ],
    ),
    (
        50,
        &[
            Rotation {
                role: "spine",
                side: None,
                axis: [0.0, 0.0, 1.0],
                deg: 45.0,
            },
            Rotation {
                role: "head",
                side: None,
                axis: [0.0, 0.0, 1.0],
                deg: 70.0,
            },
        ],
    ),
];

#[derive(Debug, Clone, Args)]
pub struct StressPosesArgs {
    /// Armature object name (a Rigify control rig, or a plain/game skeleton).
    #[arg(long)]
    pub armature: String,
    /// Remove the QA_Stress action and reset the pose instead of keying it.
    #[arg(long)]
    pub clear: bool,
    /// Save the .blend here after keying (default: not saved).
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl StressPosesArgs {
    pub fn validate(&self) -> Result<()> {
        if self.armature.trim().is_empty() {
            bail!("--armature must name an armature object");
        }
        Ok(())
    }

    fn program_args(&self, blend: Option<&Path>) -> Result<Value> {
        let roles: serde_json::Map<String, Value> = ROLES
            .iter()
            .map(|(r, p)| (r.to_string(), Value::String(p.to_string())))
            .collect();
        let poses: Vec<Value> = POSES
            .iter()
            .map(|(frame, rots)| {
                json!({
                    "frame": frame,
                    "rotations": rots.iter().map(|r| json!({
                        "role": r.role, "side": r.side, "axis": r.axis, "deg": r.deg,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(json!({
            "armature": self.armature,
            "clear": self.clear,
            "roles": roles,
            "poses": poses,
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
    args: &StressPosesArgs,
) -> Result<Value> {
    let program = bpy::program(&args.program_args(blend)?, BODY);
    run_program(exe, blend, user_prefs, &program)
}

const BODY: &str = r##"
import math
import re


def _side(name):
    n = name.lower()
    if re.search(r"(\.l$|_l$|\.l\.|left)", n):
        return "L"
    if re.search(r"(\.r$|_r$|\.r\.|right)", n):
        return "R"
    return None


def _find(arm, role, side=None):
    pat = re.compile(A["roles"][role], re.I)
    cands = []
    for pb in arm.pose.bones:
        if pb.name.lower().startswith(("mch-", "org-")):
            continue
        base = re.sub(r"^(def-|org-|mch-)", "", pb.name, flags=re.I)
        if role not in ("spine", "head"):
            base = re.sub(r"[._]?(l|r)(\.\d+)?$", "", base, flags=re.I)
        if pat.match(base) and (side is None or _side(pb.name) == side):
            cands.append(pb)
    cands.sort(key=lambda p: (0 if "_fk" in p.name else 1, p.name.lower().startswith("def-"), len(p.name)))
    return cands[0] if cands else None


def _rotate(pb, axis, deg):
    """Rotate a pose bone about a WORLD axis through its head (rig-agnostic: ignores bone roll)."""
    bpy.context.view_layer.update()
    head = pb.head.copy()
    R = Matrix.Rotation(math.radians(deg), 4, Vector(axis))
    pb.matrix = Matrix.Translation(head) @ R @ Matrix.Translation(-head) @ pb.matrix
    bpy.context.view_layer.update()


object_mode()
arm = bpy.data.objects[A["armature"]]
act = bpy.data.actions.get("QA_Stress")
if A["clear"]:
    if act:
        bpy.data.actions.remove(act)
    for pb in arm.pose.bones:
        pb.matrix_basis = Matrix()
    result = {"ok": True, "cleared": True}
else:
    for pb in arm.pose.bones:  # Rigify: switch limbs to FK so FK controls drive the pose
        if "IK_FK" in pb.keys():
            pb["IK_FK"] = 1.0
    if act:
        bpy.data.actions.remove(act)
    arm.animation_data_create()
    act = bpy.data.actions.new("QA_Stress")
    arm.animation_data.action = act
    found = {}
    select_only([arm])
    bpy.ops.object.mode_set(mode="POSE")
    try:
        for pose in A["poses"]:
            frame = pose["frame"]
            bpy.context.scene.frame_set(frame)
            for pb in arm.pose.bones:
                pb.matrix_basis = Matrix()
            for rot in pose["rotations"]:
                pb = _find(arm, rot["role"], rot["side"])
                key = f"{rot['role']}.{rot['side']}" if rot["side"] else rot["role"]
                found[key] = pb.name if pb else None
                if pb:
                    _rotate(pb, rot["axis"], rot["deg"])
            for pb in arm.pose.bones:
                for path in ("location", "rotation_quaternion", "rotation_euler", "scale"):
                    pb.keyframe_insert(path, frame=frame)
    finally:
        bpy.ops.object.mode_set(mode="OBJECT")
    sc = bpy.context.scene
    sc.frame_start, sc.frame_end = 1, 50
    missing = [k for k, v in found.items() if v is None]
    result = {"ok": True, "action": act.name, "frames": [p["frame"] for p in A["poses"]],
              "bones_used": found, "missing_roles": missing}

if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    result["saved"] = A["save"]
emit(result)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> StressPosesArgs {
        StressPosesArgs {
            armature: "RIG".into(),
            clear: false,
            save: None,
        }
    }

    #[test]
    fn validate_rejects_blank_armature() {
        assert!(
            StressPosesArgs {
                armature: "  ".into(),
                ..args()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn poses_cover_the_six_documented_frames_in_order() {
        let frames: Vec<u32> = POSES.iter().map(|(f, _)| *f).collect();
        assert_eq!(frames, vec![1, 10, 20, 30, 40, 50]);
    }

    #[test]
    fn every_rotation_names_a_known_role() {
        for (_, rots) in POSES {
            for r in rots {
                assert!(
                    ROLES.iter().any(|(name, _)| *name == r.role),
                    "unknown role {}",
                    r.role
                );
            }
        }
    }

    #[test]
    fn program_args_carry_poses_and_clear_flag() -> Result<()> {
        let v = StressPosesArgs {
            clear: true,
            ..args()
        }
        .program_args(None)?;
        assert_eq!(v["clear"], true);
        assert_eq!(v["poses"].as_array().map(Vec::len), Some(6));
        assert_eq!(v["poses"][2]["rotations"][3]["side"], "R");
        assert!(v["save"].is_null());
        Ok(())
    }
}
