//! `retarget`: copy an animated source skeleton (mocap, BVH, Mixamo, any rig) onto a target rig as a
//! new constraint-free action. Native Rust does the bone-name matching, the spine mapping, the
//! key-part judgement and the frame and action-name choice. Blender reads the rigs and writes keys.
//!
//! Residual: the bake (`BAKE_PROGRAM`) and the rig dump (`DUMP_PROGRAM`) are Blender-side Python,
//! because quaternion/matrix math and the action/fcurve API exist only in `bpy` and `mathutils`.
//! They are not a native port.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

use crate::bpy;
use crate::runner::run_program;

/// A bone as Blender reports it: its name and depth (number of ancestors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bone {
    pub name: String,
    pub depth: usize,
}

/// A rig's bones and its active action (name and frame range), as Blender reports them.
#[derive(Debug, Clone, PartialEq)]
pub struct Rig {
    pub bones: Vec<Bone>,
    pub action: Option<(String, [f64; 2])>,
}

/// Canonical body part for a normalized core name, or `None` when the name is not a mapped part.
fn canon(core: &str) -> Option<&'static str> {
    Some(match core {
        "hips" | "pelvis" => "hips",
        "neck" => "neck",
        "head" => "head",
        "shoulder" | "clavicle" | "collar" => "shoulder",
        "upperarm" | "arm" | "uparm" => "upperarm",
        "forearm" | "lowerarm" | "elbow" => "forearm",
        "hand" | "wrist" => "hand",
        "thigh" | "upleg" | "upperleg" | "hip" => "thigh",
        "shin" | "leg" | "calf" | "lowerleg" | "knee" => "shin",
        "foot" | "ankle" => "foot",
        "toe" | "toebase" | "toes" | "ball" => "toe",
        _ => return None,
    })
}

/// Spine-chain names: `spine`, `spine1`.., `chest`, `upperchest`, `torso`, `abdomen`, `back`.
fn is_spine(core: &str) -> bool {
    match core.strip_prefix("spine") {
        Some(rest) => rest.chars().all(|c| c.is_ascii_digit()),
        None => matches!(core, "chest" | "upperchest" | "torso" | "abdomen" | "back"),
    }
}

/// Removes a rig's name prefix: Mixamo `mixamorig:`, Rigify `DEF-`/`ORG-`, `cc_base_`, `Bip01 `, `b_`, `bn_`.
fn strip_rig_prefix(n: &str) -> &str {
    if let Some(rest) = n.strip_prefix("mixamorig") {
        let digits_done = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if let Some(r) = digits_done.strip_prefix(':') {
            return r;
        }
    }
    for p in ["def-", "def_", "org-", "org_", "cc_base_", "b_", "bn_"] {
        if let Some(r) = n.strip_prefix(p) {
            return r;
        }
    }
    if let Some(rest) = n.strip_prefix("bip") {
        let rest = rest.strip_prefix('0').unwrap_or(rest);
        if let Some(r) = rest.strip_prefix('1') {
            return r.strip_prefix([' ', '_']).unwrap_or(r);
        }
    }
    n
}

/// True when the lowercase name marks `letter` as its side (`left`, `l_`, `_l`, `.l.` ...).
fn has_side(n: &str, word: &str, letter: char) -> bool {
    let sep = |c: char| c == '_' || c == '.';
    n.starts_with(word)
        || n.ends_with(word)
        || n.strip_prefix(letter).is_some_and(|r| r.starts_with(sep))
        || n.strip_suffix(letter).is_some_and(|r| r.ends_with(sep))
        || n.contains(&format!(".{letter}."))
        || n.contains(&format!("_{letter}_"))
}

/// Removes the side marker that `has_side` matched, then the words `left`/`right` everywhere.
fn strip_side(n: &str, word: &str, letter: char) -> String {
    let mut s = n.to_string();
    if let Some(r) = s.strip_prefix(word) {
        s = r.to_string();
    }
    if let Some(r) = s.strip_suffix(word) {
        s = r.to_string();
    }
    if let Some(r) = s
        .strip_prefix(letter)
        .and_then(|r| r.strip_prefix(['_', '.']))
    {
        s = r.to_string();
    }
    if let Some(r) = s
        .strip_suffix(letter)
        .and_then(|r| r.strip_suffix(['_', '.']))
    {
        s = r.to_string();
    }
    s = s
        .replace(&format!(".{letter}."), "")
        .replace(&format!("_{letter}_"), "");
    s.replace("left", "").replace("right", "")
}

/// `0+` before a nonzero digit is dropped (`spine001` -> `spine1`); other zeros stay.
fn collapse_zeros(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '0' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let mut j = i;
        while chars.get(j) == Some(&'0') {
            j += 1;
        }
        if !chars.get(j).is_some_and(|c| c.is_ascii_digit()) {
            out.extend(&chars[i..j]);
        }
        i = j;
    }
    out
}

/// Normalized `(core, side)` of a bone name; side is `""`, `"L"` or `"R"`.
pub fn split(name: &str) -> (String, &'static str) {
    let n = strip_rig_prefix(&name.to_lowercase()).to_string();
    let side = if has_side(&n, "left", 'l') {
        "L"
    } else if has_side(&n, "right", 'r') {
        "R"
    } else {
        ""
    };
    let n = match side {
        "L" => strip_side(&n, "left", 'l'),
        "R" => strip_side(&n, "right", 'r'),
        _ => n,
    };
    let kept: String = n.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    (collapse_zeros(&kept), side)
}

/// `(part, side)` -> bone name, plus the spine chain ordered shallowest first (hips to neck).
type Parts = (BTreeMap<(&'static str, &'static str), String>, Vec<String>);

fn parts(rig: &Rig) -> Parts {
    let mut out = BTreeMap::new();
    let mut spine: Vec<&Bone> = Vec::new();
    for b in &rig.bones {
        let (core, side) = split(&b.name);
        if is_spine(&core) {
            spine.push(b);
            continue;
        }
        let part =
            canon(&core).or_else(|| canon(core.trim_end_matches(|c: char| c.is_ascii_digit())));
        if let Some(part) = part {
            out.entry((part, side)).or_insert_with(|| b.name.clone());
        }
    }
    spine.sort_by_key(|b| b.depth);
    (out, spine.iter().map(|b| b.name.clone()).collect())
}

/// Auto map (target bone -> source bone) and the target's hips bone. Spine chains of different
/// lengths map proportionally; any other target bone whose normalized name matches maps directly.
pub fn auto_map(src: &Rig, tgt: &Rig) -> (BTreeMap<String, String>, Option<String>) {
    let (sp, ss) = parts(src);
    let (tp, ts) = parts(tgt);
    let mut m: BTreeMap<String, String> = tp
        .iter()
        .filter_map(|(k, tb)| sp.get(k).map(|sb| (tb.clone(), sb.clone())))
        .collect();
    let denom = ts.len().saturating_sub(1).max(1) as f64;
    for (i, tb) in ts.iter().enumerate() {
        if ss.is_empty() {
            break;
        }
        let idx = (i as f64 * (ss.len() - 1) as f64 / denom).round_ties_even() as usize;
        if let Some(sb) = ss.get(idx) {
            m.insert(tb.clone(), sb.clone());
        }
    }
    let sn: BTreeMap<(String, &'static str), String> = src
        .bones
        .iter()
        .map(|b| (split(&b.name), b.name.clone()))
        .collect();
    for b in &tgt.bones {
        if m.contains_key(&b.name) {
            continue;
        }
        if let Some(sb) = sn.get(&split(&b.name)) {
            m.insert(b.name.clone(), sb.clone());
        }
    }
    let hips = tp.get(&("hips", "")).cloned();
    (m, hips)
}

/// Body parts whose absence leaves a visible error; reported, never silently skipped.
const KEY_PARTS: [&str; 6] = ["hips", "upperarm", "forearm", "thigh", "shin", "head"];

/// Target key parts with no mapped source bone, as `part` or `part.side`, sorted.
pub fn unmapped_key_parts(tgt: &Rig, bmap: &BTreeMap<String, String>) -> Vec<String> {
    let (tp, _) = parts(tgt);
    let mut out: Vec<String> = tp
        .iter()
        .filter(|((p, _), b)| KEY_PARTS.contains(p) && !bmap.contains_key(b.as_str()))
        .map(|((p, sd), _)| {
            if sd.is_empty() {
                p.to_string()
            } else {
                format!("{p}.{sd}")
            }
        })
        .collect();
    out.sort();
    out
}

/// The bone map, hips, judged gaps and the bake range/name, decided before Blender touches the rigs.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub map: BTreeMap<String, String>,
    pub hips: Option<String>,
    pub unmapped_key_parts: Vec<String>,
    pub frames: Option<[i64; 2]>,
    pub action_name: String,
}

/// Builds the plan from both rigs. `explicit` is a user map `{target_bone: source_bone}`, else auto.
/// Bones absent from either rig are dropped from the map, as the bake would fail on them.
pub fn plan(
    src: &Rig,
    tgt: &Rig,
    explicit: Option<BTreeMap<String, String>>,
    frames: Option<[i64; 2]>,
    name: Option<&str>,
) -> Plan {
    let (mut bmap, hips) = match explicit {
        None => auto_map(src, tgt),
        Some(user) => {
            let (_, auto_hips) = auto_map(src, tgt);
            let hips = auto_hips.filter(|h| user.contains_key(h));
            (user, hips)
        }
    };
    bmap.retain(|t, s| {
        tgt.bones.iter().any(|b| &b.name == t) && src.bones.iter().any(|b| &b.name == s)
    });
    let hips = hips.filter(|h| bmap.contains_key(h));
    let unmapped = unmapped_key_parts(tgt, &bmap);
    let frames = frames.or_else(|| {
        src.action
            .as_ref()
            .map(|(_, r)| [r[0].round_ties_even() as i64, r[1].round_ties_even() as i64])
    });
    let action_name = name
        .map(str::to_string)
        .or_else(|| src.action.as_ref().map(|(n, _)| n.clone()))
        .unwrap_or_else(|| "Retarget".to_string());
    Plan {
        map: bmap,
        hips,
        unmapped_key_parts: unmapped,
        frames,
        action_name,
    }
}

/// Reads a user map file: a JSON object of `{target_bone: source_bone}` strings.
pub fn read_map(path: &Path) -> Result<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(path)?;
    let value: Value = serde_json::from_str(&text)?;
    let Some(obj) = value.as_object() else {
        bail!("map file must be a JSON object {{target_bone: source_bone}}");
    };
    let mut out = BTreeMap::new();
    for (t, s) in obj {
        let Some(s) = s.as_str() else {
            bail!("map entry {t:?} must map to a source bone name string");
        };
        out.insert(t.clone(), s.to_string());
    }
    Ok(out)
}

/// Parses the rig dump Blender emits: `{"bones": [{"name", "depth"}], "action": {"name", "range"} | null}`.
pub fn parse_rig(v: &Value) -> Result<Rig> {
    let bones = v
        .get("bones")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("rig dump has no bones"))?
        .iter()
        .map(|b| {
            let name = b
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let depth = b.get("depth").and_then(Value::as_u64).unwrap_or_default() as usize;
            Bone { name, depth }
        })
        .collect();
    let action = match v.get("action") {
        Some(a) if !a.is_null() => {
            let name = a
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let r = a.get("range").and_then(Value::as_array).map(|r| {
                [
                    r.first().and_then(Value::as_f64).unwrap_or(0.0),
                    r.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                ]
            });
            r.map(|r| (name, r))
        }
        _ => None,
    };
    Ok(Rig { bones, action })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_map_resolves_blender_relative_map_against_blend_directory() -> Result<()> {
        let root = std::env::temp_dir().join(format!("bt-map-{}", std::process::id()));
        std::fs::create_dir_all(root.join("shots/maps"))?;
        std::fs::write(root.join("shots/maps/rig.json"), r#"{"Hips": "pelvis"}"#)?;
        std::fs::write(root.join("rig.json"), r#"{"Hips": "from_parent"}"#)?;
        let blend = root.join("shots/a.blend");
        let rel = read_map(&bpy::abspath("//maps/rig.json", Some(&blend))?);
        let nested = read_map(&bpy::abspath("//../rig.json", Some(&blend))?);
        let abs = read_map(&bpy::abspath(
            &root.join("shots/maps/rig.json").display().to_string(),
            Some(&blend),
        )?);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(rel?.get("Hips").map(String::as_str), Some("pelvis"));
        assert_eq!(nested?.get("Hips").map(String::as_str), Some("from_parent"));
        assert_eq!(abs?.get("Hips").map(String::as_str), Some("pelvis"));
        Ok(())
    }

    fn rig(names: &[(&str, usize)]) -> Rig {
        Rig {
            bones: names
                .iter()
                .map(|(n, d)| Bone {
                    name: n.to_string(),
                    depth: *d,
                })
                .collect(),
            action: None,
        }
    }

    #[test]
    fn split_normalizes_mixamo_and_rigify_names() {
        assert_eq!(split("mixamorig:LeftUpLeg"), ("upleg".to_string(), "L"));
        assert_eq!(split("DEF-upper_arm.R"), ("upperarm".to_string(), "R"));
        assert_eq!(split("spine.001"), ("spine1".to_string(), ""));
    }

    #[test]
    fn auto_map_pairs_mixamo_to_rigify_arm_and_leg() {
        let src = rig(&[
            ("mixamorig:Hips", 0),
            ("mixamorig:LeftArm", 1),
            ("mixamorig:LeftUpLeg", 1),
        ]);
        let tgt = rig(&[("hips", 0), ("DEF-upper_arm.L", 1), ("DEF-thigh.L", 1)]);
        let (m, hips) = auto_map(&src, &tgt);
        assert_eq!(
            m.get("DEF-upper_arm.L").map(String::as_str),
            Some("mixamorig:LeftArm")
        );
        assert_eq!(
            m.get("DEF-thigh.L").map(String::as_str),
            Some("mixamorig:LeftUpLeg")
        );
        assert_eq!(hips.as_deref(), Some("hips"));
    }

    #[test]
    fn unmapped_key_parts_reports_missing_side() {
        let tgt = rig(&[("hips", 0), ("upper_arm.L", 1), ("upper_arm.R", 1)]);
        let bmap = BTreeMap::from([("hips".to_string(), "hips".to_string())]);
        assert_eq!(
            unmapped_key_parts(&tgt, &bmap),
            vec!["upperarm.L".to_string(), "upperarm.R".to_string()]
        );
    }

    #[test]
    fn plan_takes_action_range_and_name_when_not_given() {
        let mut src = rig(&[("hips", 0)]);
        src.action = Some(("Walk".to_string(), [1.4, 120.0]));
        let tgt = rig(&[("hips", 0)]);
        let p = plan(&src, &tgt, None, None, None);
        assert_eq!(p.frames, Some([1, 120]));
        assert_eq!(p.action_name, "Walk");
    }
}
/// Arguments for `retarget`: a source rig's animation onto a target rig, as a new action.
#[derive(Debug, Clone, Args)]
pub struct RetargetArgs {
    /// Source rig (animated: mocap, BVH, Mixamo or any rig).
    #[arg(long)]
    pub source: String,
    /// Target rig that receives the keys.
    #[arg(long)]
    pub target: String,
    /// `auto`, or a JSON file {target_bone: source_bone}.
    #[arg(long, default_value = "auto")]
    pub map: String,
    /// Frame range to bake, as START END (default: the source action's range).
    #[arg(long, num_args = 2, value_names = ["START", "END"])]
    pub frames: Option<Vec<i64>>,
    /// Bake without hips translation.
    #[arg(long)]
    pub in_place: bool,
    /// Name of the new action (default: the source action's name).
    #[arg(long)]
    pub name: Option<String>,
    /// Print the bone map and judged gaps instead of baking.
    #[arg(long)]
    pub show_map: bool,
    /// Save the .blend to this path after baking.
    #[arg(long)]
    pub save: Option<String>,
}

impl RetargetArgs {
    /// Rejects requests that cannot run before Blender is launched.
    pub fn validate(&self) -> Result<()> {
        if let Some(f) = &self.frames {
            match f.as_slice() {
                [start, end] if start <= end => {}
                _ => bail!("--frames needs START <= END"),
            }
        }
        Ok(())
    }

    fn frames_arg(&self) -> Option<[i64; 2]> {
        match self.frames.as_deref() {
            Some([a, b]) => Some([*a, *b]),
            _ => None,
        }
    }
}

/// Dumps both rigs (bones with depth, active action) so Rust can plan the map.
const DUMP_PROGRAM: &str = r##"
def rig(ob):
    a = ob.animation_data.action if ob.animation_data else None
    return {"bones": [{"name": b.name, "depth": len(b.parent_recursive)} for b in ob.data.bones],
            "action": None if a is None else {"name": a.name, "range": [a.frame_range[0], a.frame_range[1]]}}

emit({"source": rig(bpy.data.objects[A["source"]]), "target": rig(bpy.data.objects[A["target"]])})
"##;

/// Plans in Rust, dumps the rigs, bakes the planned map in Blender, and merges the results.
pub fn run(
    exe: &Path,
    blend: Option<&Path>,
    user_prefs: bool,
    args: &RetargetArgs,
) -> Result<Value> {
    args.validate()?;
    let dump = run_program(
        exe,
        blend,
        user_prefs,
        &bpy::program(
            &json!({"source": args.source, "target": args.target}),
            DUMP_PROGRAM,
        ),
    )?;
    let src = parse_rig(dump.get("source").unwrap_or(&Value::Null))?;
    let tgt = parse_rig(dump.get("target").unwrap_or(&Value::Null))?;
    let explicit = if args.map == "auto" {
        None
    } else {
        Some(read_map(&bpy::abspath(&args.map, blend)?)?)
    };
    let p = plan(
        &src,
        &tgt,
        explicit,
        args.frames_arg(),
        args.name.as_deref(),
    );
    if args.show_map {
        return Ok(
            json!({"ok": true, "map": p.map, "hips": p.hips, "unmapped_key_parts": p.unmapped_key_parts}),
        );
    }
    if p.map.is_empty() {
        bail!("no bones mapped: pass --map map.json {{target_bone: source_bone}}");
    }
    let Some(frames) = p.frames else {
        bail!("source has no action: pass --frames");
    };
    let bake_args = json!({
        "source": args.source, "target": args.target, "map": p.map, "hips": p.hips,
        "frames": frames, "in_place": args.in_place, "name": p.action_name, "save": args.save,
    });
    let baked = run_program(
        exe,
        blend,
        user_prefs,
        &bpy::program(&bake_args, BAKE_PROGRAM),
    )?;
    Ok(json!({
        "ok": true,
        "action": baked.get("action"),
        "frames": frames,
        "mapped": p.map.len(),
        "hips": p.hips,
        "hips_scale": baked.get("hips_scale"),
        "unmapped_key_parts": p.unmapped_key_parts,
        "max_error_deg": baked.get("max_error_deg"),
        "saved": baked.get("saved"),
    }))
}

/// Blender-side bake: keys each mapped target bone to the source's rotation change from rest, with
/// optional hips translation scaled by the hips-height ratio. Residual Python (mathutils/bpy only).
const BAKE_PROGRAM: &str = r##"
import math
object_mode()
from bpy_extras import anim_utils

def _rot(mat):
    return mat.to_3x3().normalized().to_quaternion()

src = bpy.data.objects[A["source"]]
tgt = bpy.data.objects[A["target"]]
bmap, hips, in_place = A["map"], A["hips"], A["in_place"]
f0, f1 = A["frames"]
tw_rot = _rot(tgt.matrix_world)
order = sorted(tgt.data.bones, key=lambda b: len(b.parent_recursive))
rest_rel = {b.name: (b.parent.matrix_local.inverted() @ b.matrix_local if b.parent else b.matrix_local.copy())
            for b in order}
t_rest_w = {b: _rot(tgt.matrix_world @ tgt.data.bones[b].matrix_local) for b in bmap}
sc = bpy.context.scene
sc.frame_set(f0)
s_rest_w = {s: _rot(src.matrix_world @ src.data.bones[s].matrix_local) for s in bmap.values()}
ratio = 1.0
if hips:
    sh = (src.matrix_world @ src.data.bones[bmap[hips]].head_local).z
    th = (tgt.matrix_world @ tgt.data.bones[hips].head_local).z
    ratio = th / sh if abs(sh) > 1e-6 else 1.0
    s_hips_rest = src.matrix_world @ src.data.bones[bmap[hips]].head_local
    t_hips_rest = tgt.matrix_world @ tgt.data.bones[hips].head_local
keys = {b: [] for b in bmap}
locs = []
err = 0.0
for f in range(f0, f1 + 1):
    sc.frame_set(f)
    pose = {}
    for b in order:
        M_parent = pose.get(b.parent.name, Matrix.Identity(4)) if b.parent else Matrix.Identity(4)
        base = M_parent @ rest_rel[b.name]
        if b.name not in bmap:
            pose[b.name] = base
            continue
        s = bmap[b.name]
        sw = _rot(src.matrix_world @ src.pose.bones[s].matrix)
        dw = sw @ s_rest_w[s].inverted() @ t_rest_w[b.name]
        da = tw_rot.inverted() @ dw
        lq = _rot(base).inverted() @ da
        prev = keys[b.name][-1][1] if keys[b.name] else None
        if prev is not None and lq.dot(prev) < 0:
            lq.negate()
        loc = Vector()
        if b.name == hips and not in_place:
            hs = src.matrix_world @ src.pose.bones[s].head
            want_w = t_hips_rest + (hs - s_hips_rest) * ratio
            want_a = tgt.matrix_world.inverted() @ want_w
            loc = base.to_3x3().inverted() @ (want_a - base.translation)
            locs.append((f, loc.copy()))
        pose[b.name] = base @ Matrix.Translation(loc) @ lq.to_matrix().to_4x4()
        keys[b.name].append((f, lq))
        got = tw_rot @ _rot(pose[b.name])
        a = (got @ t_rest_w[b.name].inverted()).rotation_difference(sw @ s_rest_w[s].inverted()).angle
        err = max(err, math.degrees(min(a, 2 * math.pi - a)))
act = bpy.data.actions.new(f"{tgt.name}|{A['name']}")
act.use_fake_user = True
tgt.animation_data_create()
tgt.animation_data.action = act
slot = tgt.animation_data.action_slot or act.slots.new(id_type="OBJECT", name=tgt.name)
tgt.animation_data.action_slot = slot
cb = anim_utils.action_ensure_channelbag_for_slot(act, slot)

def write(path, idx, group, pts):
    fc = cb.fcurves.ensure(path, index=idx, group_name=group)
    fc.keyframe_points.add(len(pts))
    fc.keyframe_points.foreach_set("co", [v for p in pts for v in p])
    fc.keyframe_points.foreach_set("interpolation", [bpy.types.Keyframe.bl_rna.properties["interpolation"].enum_items["LINEAR"].value] * len(pts))
    fc.update()
for b, ks in keys.items():
    tgt.pose.bones[b].rotation_mode = "QUATERNION"
    for i in range(4):
        write(f'pose.bones["{b}"].rotation_quaternion', i, b, [(f, q[i]) for f, q in ks])
if locs:
    for i in range(3):
        write(f'pose.bones["{hips}"].location', i, hips, [(f, v[i]) for f, v in locs])
sc.frame_set(f0)
result = {"ok": True, "action": act.name, "hips_scale": round(ratio, 4), "max_error_deg": round(err, 3)}
if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=bpy.path.abspath(A["save"]))
    result["saved"] = A["save"]
emit(result)
"##;
