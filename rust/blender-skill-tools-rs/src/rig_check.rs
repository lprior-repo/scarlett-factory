//! `rig-check`: validate a skeleton and its skinned meshes for animation and engine export, with
//! optional safe fixes. Blender measures (transforms, bones, weights, KD-tree symmetry samples);
//! Rust judges every error and warning against the profile and limits.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

use crate::bind::CLEANUP;
use crate::bpy;
use crate::runner::run_program;

pub const PROFILES: [&str; 4] = ["game", "roblox", "unity", "unreal"];

#[derive(Debug, Clone, Args)]
pub struct RigCheckArgs {
    /// Armature object name.
    #[arg(long)]
    pub armature: String,
    /// Skinned mesh names (default: meshes with an armature modifier pointing at the armature).
    #[arg(long, num_args = 1..)]
    pub meshes: Vec<String>,
    /// Naming profile: game, roblox (R15), unity (Humanoid map), unreal (mannequin).
    #[arg(long, default_value = "game", value_parser = PROFILES)]
    pub profile: String,
    /// Clean weights, limit influences and drop orphan groups before checking.
    #[arg(long)]
    pub fix: bool,
    /// Maximum bone influences per vertex.
    #[arg(long, default_value_t = 4)]
    pub limit: u32,
    /// Save the .blend here after checking (default: not saved).
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl RigCheckArgs {
    pub fn validate(&self) -> Result<()> {
        if self.limit == 0 {
            bail!("--limit must be at least 1");
        }
        Ok(())
    }

    fn program_args(&self, blend: Option<&Path>) -> Result<Value> {
        Ok(json!({
            "armature": self.armature,
            "meshes": self.meshes,
            "profile": self.profile,
            "fix": self.fix,
            "limit": self.limit,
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
    args: &RigCheckArgs,
) -> Result<Value> {
    let program = bpy::program(&args.program_args(blend)?, &format!("{CLEANUP}\n{BODY}"));
    let facts = run_program(exe, blend, user_prefs, &program)?;
    Ok(assemble(&facts, args))
}

/// Mirror a bone or group name to its L/R partner (first matching affix pair), or None.
pub fn mirror(name: &str) -> Option<String> {
    const PAIRS: [(&str, &str); 6] = [
        (".L", ".R"),
        ("_L", "_R"),
        (".l", ".r"),
        ("_l", "_r"),
        ("Left", "Right"),
        ("left", "right"),
    ];
    for (a, b) in PAIRS {
        if name.contains(a) {
            return Some(name.replace(a, b));
        }
        if name.contains(b) {
            return Some(name.replace(b, a));
        }
    }
    None
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn vec3(v: &Value) -> [f64; 3] {
    let a = v.as_array();
    let g = |i: usize| {
        a.and_then(|a| a.get(i))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    [g(0), g(1), g(2)]
}

/// Judge the measured facts. Errors fail the check; warnings are advisory.
pub fn assemble(facts: &Value, args: &RigCheckArgs) -> Value {
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let bones = facts["bones"].as_array().cloned().unwrap_or_default();
    let names: Vec<String> = bones
        .iter()
        .filter_map(|b| b["name"].as_str().map(str::to_owned))
        .collect();

    let arm_scale = vec3(&facts["arm_scale"]);
    let arm_rot = vec3(&facts["arm_rot"]);
    if arm_scale.iter().any(|s| (s - 1.0).abs() > 1e-4) || arm_rot.iter().any(|r| r.abs() > 1e-4) {
        errors.push(format!(
            "armature object transform not applied (scale ({}, {}, {}), rot ({}, {}, {}))",
            arm_scale[0], arm_scale[1], arm_scale[2], arm_rot[0], arm_rot[1], arm_rot[2]
        ));
    }

    let roots: Vec<&Value> = bones
        .iter()
        .filter(|b| !b["parent"].as_bool().unwrap_or(false))
        .collect();
    let rooted: Vec<&str> = roots
        .iter()
        .filter(|b| b["deform"].as_bool().unwrap_or(false) || num(b, "children") > 0)
        .filter_map(|b| b["name"].as_str())
        .collect();
    if rooted.len() > 1 {
        let first: Vec<&str> = roots
            .iter()
            .take(5)
            .filter_map(|b| b["name"].as_str())
            .collect();
        warnings.push(format!(
            "{} root bones {:?} - engines expect one hierarchy root",
            roots.len(),
            first
        ));
    }
    if let Some(r) = roots
        .first()
        .filter(|r| r["head_dist"].as_f64().unwrap_or(0.0) > 1e-3)
    {
        warnings.push(format!(
            "root bone '{}' not at world origin",
            r["name"].as_str().unwrap_or_default()
        ));
    }

    let zero: Vec<String> = bones
        .iter()
        .filter(|b| b["length"].as_f64().unwrap_or(0.0) < 1e-5)
        .filter_map(|b| b["name"].as_str().map(str::to_owned))
        .collect();
    if !zero.is_empty() {
        errors.push(format!(
            "zero-length bones: {:?}",
            &zero[..zero.len().min(10)]
        ));
    }

    let unpaired: Vec<String> = names
        .iter()
        .filter(|n| mirror(n).is_some_and(|m| m != **n && !names.contains(&m)))
        .cloned()
        .collect();
    if !unpaired.is_empty() {
        warnings.push(format!(
            "L/R bones without mirror partner: {:?}",
            &unpaired[..unpaired.len().min(10)]
        ));
    }

    let zaxis = |n: &str| {
        bones
            .iter()
            .find(|b| b["name"].as_str() == Some(n))
            .map(|b| vec3(&b["z"]))
    };
    let roll_bad: Vec<String> = names
        .iter()
        .filter_map(|n| {
            let m = mirror(n).filter(|m| m != n && names.contains(m))?;
            if *n >= m {
                return None;
            }
            let (za, zb) = (zaxis(n)?, zaxis(&m)?);
            let bad = (za[0] + zb[0]).abs() > 0.05
                || (za[1] - zb[1]).abs() > 0.05
                || (za[2] - zb[2]).abs() > 0.05;
            bad.then(|| n.clone())
        })
        .collect();
    if !roll_bad.is_empty() {
        warnings.push(format!(
            "asymmetric bone roll vs mirror: {:?} (recalc roll / symmetrize)",
            &roll_bad[..roll_bad.len().min(10)]
        ));
    }

    let constrained = strings(&facts["constrained"]);
    if !constrained.is_empty() {
        warnings.push(format!(
            "{} deform bones have constraints - bake animation before export",
            constrained.len()
        ));
    }

    let deform_count = num(facts, "deform_bones");
    let profile = &facts["profile"];
    match args.profile.as_str() {
        "roblox" => {
            let missing = strings(&profile["r15_missing"]);
            if !missing.is_empty() {
                errors.push(format!("R15 bones missing: {missing:?}"));
            }
        }
        "unity" => {
            let miss: Vec<String> = profile["humanoid_map"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, v)| v.is_null())
                .map(|(k, _)| k.clone())
                .collect();
            if !miss.is_empty() {
                warnings.push(format!(
                    "Humanoid auto-map may fail for: {miss:?} (map manually in Unity Avatar)"
                ));
            }
        }
        "unreal" => {
            let n = strings(&profile["mannequin_missing"]).len();
            if n > 0 {
                warnings.push(format!(
                    "{n} UE mannequin names missing - IK Retargeter needs manual chains"
                ));
            }
        }
        _ => {}
    }
    if deform_count > 300 {
        warnings.push(format!("{deform_count} deform bones - heavy for games"));
    }

    let limit = args.limit as u64;
    let mut skin = Map::new();
    for (mesh, s) in facts["skin"].as_object().into_iter().flatten() {
        let (unw, over, unnorm) = (
            num(s, "unweighted"),
            num(s, &format!("over_{limit}")),
            num(s, "not_normalized"),
        );
        let (on_root, asym) = (
            num(s, "weights_on_root"),
            num(s, "asymmetric_verts_sampled"),
        );
        let orphans = strings(&s["groups_without_bone"]);
        if unw > 0 {
            errors.push(format!("{mesh}: {unw} unweighted verts (they won't move)"));
        }
        if over > 0 {
            errors.push(format!("{mesh}: {over} verts > {limit} influences"));
        }
        if unnorm > 0 {
            warnings.push(format!(
                "{mesh}: {unnorm} verts with weights not summing to 1"
            ));
        }
        if on_root > 0 && args.profile == "roblox" {
            errors.push(format!(
                "{mesh}: {on_root} verts weighted to root (Roblox forbids)"
            ));
        }
        if !orphans.is_empty() {
            warnings.push(format!(
                "{mesh}: vertex groups without bones {:?}",
                &orphans[..orphans.len().min(5)]
            ));
        }
        if asym > 0 {
            warnings.push(format!(
                "{mesh}: ~{asym} sampled verts with asymmetric L/R weights (mirror weights?)"
            ));
        }
        skin.insert(mesh.clone(), s.clone());
    }

    json!({
        "ok": true,
        "pass": errors.is_empty(),
        "errors": errors,
        "warnings": warnings,
        "bones": bones.len(),
        "deform_bones": deform_count,
        "profile": profile,
        "skin": skin,
        "fixed": args.fix,
    })
}

/// Blender-side measurement. Emits raw facts; the thresholds and messages are judged in Rust.
const BODY: &str = r##"
import re
from mathutils.kdtree import KDTree

R15 = ["LowerTorso", "UpperTorso", "Head", "LeftUpperArm", "LeftLowerArm", "LeftHand", "RightUpperArm",
       "RightLowerArm", "RightHand", "LeftUpperLeg", "LeftLowerLeg", "LeftFoot", "RightUpperLeg",
       "RightLowerLeg", "RightFoot"]
HUMANOID = {
    "Hips": r"hips|pelvis$|^spine$|root_?hips", "Spine": r"spine(\.001|_01|1)?$|^spine$",
    "Head": r"head$|^spine\.006$", "LeftUpperLeg": r"(thigh|upleg|upperleg|upper_leg)[._]?l|left.?(up|upper).?leg",
    "LeftLowerLeg": r"(shin|calf|^leg|lowerleg|lower_leg)[._]?l|left.?(lower)?leg$",
    "LeftFoot": r"foot[._]?l|left.?foot", "RightUpperLeg": r"(thigh|upleg|upperleg|upper_leg)[._]?r|right.?(up|upper).?leg",
    "RightLowerLeg": r"(shin|calf|lowerleg|lower_leg)[._]?r|right.?(lower)?leg$",
    "RightFoot": r"foot[._]?r|right.?foot", "LeftUpperArm": r"(upper_?arm|upperarm|^arm)[._]?l|left.?arm",
    "LeftLowerArm": r"(forearm|lowerarm|lower_arm)[._]?l|left.?fore.?arm", "LeftHand": r"hand[._]?l|left.?hand",
    "RightUpperArm": r"(upper_?arm|upperarm|^arm)[._]?r|right.?arm",
    "RightLowerArm": r"(forearm|lowerarm|lower_arm)[._]?r|right.?fore.?arm", "RightHand": r"hand[._]?r|right.?hand",
}
UE = ["root", "pelvis", "spine_01", "spine_02", "spine_03", "neck_01", "head", "clavicle_l", "upperarm_l",
      "lowerarm_l", "hand_l", "clavicle_r", "upperarm_r", "lowerarm_r", "hand_r", "thigh_l", "calf_l",
      "foot_l", "ball_l", "thigh_r", "calf_r", "foot_r", "ball_r"]


def _mirror(name):
    for a, b in ((".L", ".R"), ("_L", "_R"), (".l", ".r"), ("_l", "_r"), ("Left", "Right"), ("left", "right")):
        if a in name:
            return name.replace(a, b)
        if b in name:
            return name.replace(b, a)
    return None


object_mode()
arm = bpy.data.objects[A["armature"]]
bones = arm.data.bones
limit, profile = A["limit"], A["profile"]
if A["meshes"]:
    obs = [bpy.data.objects[n] for n in A["meshes"]]
else:
    obs = [o for o in bpy.data.objects if o.type == "MESH" and any(
        m.type == "ARMATURE" and m.object == arm for m in o.modifiers)]
deform = [b for b in bones if b.use_deform]
roots = [b for b in bones if b.parent is None]
deform_names = {b.name for b in deform}
root_names = {b.name for b in roots}

bone_facts = [{"name": b.name, "length": b.length, "deform": b.use_deform, "parent": b.parent is not None,
               "children": len(b.children), "z": list(b.z_axis),
               "head_dist": (arm.matrix_world @ b.head_local).length} for b in bones]
constrained = [pb.name for pb in arm.pose.bones if bones[pb.name].use_deform
               and any(c.enabled for c in pb.constraints)]
prof = {}
if profile == "roblox":
    prof["r15_missing"] = [n for n in R15 if n not in bones]
elif profile == "unity":
    mapped = {}
    for k, p in HUMANOID.items():
        mapped[k] = next((n for n in [b.name for b in deform] if re.search(p, n, re.I) and n not in mapped.values()), None)
    prof["humanoid_map"] = mapped
elif profile == "unreal":
    prof["mannequin_missing"] = [n for n in UE if n not in bones]

skin = {}
for ob in obs:
    if A["fix"]:
        cleanup(ob, limit=limit, clean=0.001)
        for g in [g for g in ob.vertex_groups if g.name not in bones]:
            ob.vertex_groups.remove(g)
    gi = {g.index: g.name for g in ob.vertex_groups}
    unw = over = unnorm = on_root = on_nondeform = 0
    for v in ob.data.vertices:
        ws = [(gi.get(g.group), g.weight) for g in v.groups if g.weight > 1e-4]
        dws = [w for n, w in ws if n in deform_names]
        unw += not dws
        over += len(dws) > limit
        unnorm += bool(dws) and abs(sum(dws) - 1) > 0.01
        on_root += any(n in root_names for n, _ in ws)
        on_nondeform += any(n in bones and n not in deform_names for n, _ in ws)
    orphan_groups = [g.name for g in ob.vertex_groups if g.name not in bones]
    empty_deform = [n for n in deform_names if n not in ob.vertex_groups]
    asym = 0
    verts = ob.data.vertices
    kd = KDTree(len(verts))
    for v in verts:
        kd.insert(v.co, v.index)
    kd.balance()
    for v in verts[:: max(1, len(verts) // 2000)]:
        co = v.co.copy()
        co.x = -co.x
        _, j, d = kd.find(co)
        if j is None or d > 1e-3 or v.co.x < 1e-4:
            continue
        a = {gi.get(g.group): g.weight for g in v.groups}
        b = {gi.get(g.group): g.weight for g in verts[j].groups}
        for n, w in a.items():
            m = _mirror(n) if n else None
            if m and abs(w - b.get(m, 0)) > 0.1:
                asym += 1
                break
    skin[ob.name] = {"verts": len(verts), "unweighted": unw, f"over_{limit}": over, "not_normalized": unnorm,
                     "weights_on_root": on_root, "weights_on_nondeform": on_nondeform,
                     "groups_without_bone": orphan_groups[:10], "asymmetric_verts_sampled": asym,
                     "deform_bones_without_group": len(empty_deform)}

result = {"arm_scale": list(arm.scale), "arm_rot": list(arm.rotation_euler), "bones": bone_facts,
          "constrained": constrained, "profile": prof, "deform_bones": len(deform), "skin": skin,
          "fixed": A["fix"]}
if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    result["saved"] = A["save"]
emit(result)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> RigCheckArgs {
        RigCheckArgs {
            armature: "RIG".into(),
            meshes: vec![],
            profile: "game".into(),
            fix: false,
            limit: 4,
            save: None,
        }
    }

    #[test]
    fn mirror_swaps_each_affix_pair() {
        assert_eq!(mirror("upper_arm.L").as_deref(), Some("upper_arm.R"));
        assert_eq!(mirror("hand_l").as_deref(), Some("hand_r"));
        assert_eq!(mirror("LeftLeg").as_deref(), Some("RightLeg"));
        assert_eq!(mirror("spine"), None);
    }

    #[test]
    fn zero_length_bone_fails_the_check() {
        let facts = json!({
            "arm_scale": [1, 1, 1], "arm_rot": [0, 0, 0],
            "bones": [{"name": "root", "length": 0.0, "deform": true, "parent": false, "children": 0,
                       "z": [0, 0, 1], "head_dist": 0.0}],
            "profile": {}, "deform_bones": 1, "skin": {}, "constrained": []
        });
        let v = assemble(&facts, &args());
        assert_eq!(v["pass"], false);
        assert!(
            v["errors"][0]
                .as_str()
                .unwrap_or_default()
                .contains("zero-length bones")
        );
    }

    #[test]
    fn roblox_missing_r15_bone_is_an_error_and_unweighted_verts_fail() {
        let mut a = args();
        a.profile = "roblox".into();
        let facts = json!({
            "arm_scale": [1, 1, 1], "arm_rot": [0, 0, 0], "bones": [], "constrained": [],
            "profile": {"r15_missing": ["Head"]}, "deform_bones": 0,
            "skin": {"Body": {"unweighted": 3, "over_4": 0, "not_normalized": 0,
                              "weights_on_root": 0, "asymmetric_verts_sampled": 0,
                              "groups_without_bone": []}},
        });
        let v = assemble(&facts, &a);
        let errors: Vec<&str> = v["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert!(errors.iter().any(|e| e.contains("R15 bones missing")));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Body: 3 unweighted verts"))
        );
    }

    #[test]
    fn unmirrored_bone_is_a_warning_not_an_error() {
        let facts = json!({
            "arm_scale": [1, 1, 1], "arm_rot": [0, 0, 0],
            "bones": [{"name": "hand.L", "length": 1.0, "deform": true, "parent": true, "children": 0,
                       "z": [0, 0, 1], "head_dist": 0.0}],
            "profile": {}, "deform_bones": 1, "skin": {}, "constrained": []
        });
        let v = assemble(&facts, &args());
        assert_eq!(v["pass"], true);
        assert!(
            v["warnings"][0]
                .as_str()
                .unwrap_or_default()
                .contains("without mirror partner")
        );
    }
}
