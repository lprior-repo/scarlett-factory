//! `loop-check`: does a cycle loop? Compares per-bone armature-space poses at the first and last
//! frame (pops) and the motion across the seam (hitches: kinks and speed dips). `--fix` keys every
//! F-curve's first-frame value onto the last frame when the cycle pops. Blender samples the seam
//! poses; Rust removes root travel and judges them, so the thresholds and classification are
//! unit-tested without Blender.

use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

use crate::bpy;
use crate::round_to;
use crate::runner::run_program;

#[derive(Debug, Clone, Args)]
pub struct LoopArgs {
    /// Armature (or plain object) to check.
    #[arg(long)]
    pub object: String,
    /// Action to check (default: the object's current action).
    #[arg(long)]
    pub action: Option<String>,
    /// First and last frame (default: the action's frame range).
    #[arg(long, num_args = 2, value_names = ["FIRST", "LAST"])]
    pub frames: Option<Vec<i64>>,
    /// Angular tolerance in degrees.
    #[arg(long, default_value_t = 0.5)]
    pub tol_deg: f64,
    /// Translation tolerance in metres.
    #[arg(long, default_value_t = 0.001)]
    pub tol_m: f64,
    /// Root bone whose ground (X/Y) travel is ignored; its children inherit the removal.
    #[arg(long)]
    pub root_motion: Option<String>,
    /// Key every F-curve's first-frame value onto the last frame when the cycle pops.
    #[arg(long)]
    pub fix: bool,
    /// Save the .blend to this path after running.
    #[arg(long)]
    pub save: Option<String>,
}

impl LoopArgs {
    /// Rejects requests that cannot run before Blender is launched.
    pub fn validate(&self) -> Result<()> {
        if self.tol_deg < 0.0 || self.tol_m < 0.0 {
            bail!("tolerances must be non-negative");
        }
        if let Some(f) = &self.frames {
            match f.as_slice() {
                [first, last] if last > first => {}
                _ => bail!("--frames LAST must be after FIRST"),
            }
        }
        Ok(())
    }

    fn frame_pair(&self) -> Option<(i64, i64)> {
        match self.frames.as_deref() {
            Some([a, b]) => Some((*a, *b)),
            _ => None,
        }
    }

    /// The JSON the Blender-side program reads as `A`, for one pass.
    fn pass(
        &self,
        fix: bool,
        sample: bool,
        frames: Option<(i64, i64)>,
        save: Option<&str>,
    ) -> Value {
        json!({
            "object": self.object,
            "action": self.action,
            "frames": frames.map(|(a, b)| [a, b]),
            "root": self.root_motion,
            "fix": fix,
            "sample": sample,
            "save": save,
        })
    }
}

/// A bone's armature-space pose: quaternion `[w, x, y, z]` and translation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub q: [f64; 4],
    pub t: [f64; 3],
}

/// Poses of every bone at one frame, keyed by bone name.
pub type Bones = BTreeMap<String, Pose>;

#[derive(Debug, Clone, PartialEq)]
pub struct Pop {
    pub bone: String,
    pub rot_deg: f64,
    pub loc_m: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hitch {
    pub bone: String,
    pub deg_per_frame_in: f64,
    pub deg_per_frame_out: f64,
    pub kind: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Judgement {
    pub pops: Vec<Pop>,
    pub hitches: Vec<Hitch>,
}

type V3 = [f64; 3];

fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

/// Rotation taking `a` to `b`, as `conj(a) * b` (Blender's `rotation_difference`).
fn rot_diff(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    qmul([a[0], -a[1], -a[2], -a[3]], b)
}

fn vlen(v: V3) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn vdot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vsub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vadd(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn vscale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// Smallest rotation angle between two poses, in degrees (0..=180).
fn angle_deg(a: &Pose, b: &Pose) -> f64 {
    let d = rot_diff(a.q, b.q);
    (2.0 * vlen([d[1], d[2], d[3]]).atan2(d[0].abs())).to_degrees()
}

/// Signed angular velocity `a -> b` as an exponential-map vector in degrees per frame.
/// The quaternion is taken on the short side (w >= 0), so direction reversals stay visible.
fn angular_velocity(a: &Pose, b: &Pose) -> V3 {
    let mut d = rot_diff(a.q, b.q);
    if d[0] < 0.0 {
        d = d.map(|x| -x);
    }
    let v = [d[1], d[2], d[3]];
    let s = vlen(v);
    let k = if s < 1e-12 {
        2.0
    } else {
        2.0 * s.atan2(d[0]) / s
    };
    vscale(v, k.to_degrees())
}

/// Frames the judgement needs: the first three and last three frames of the cycle.
pub fn seam_frames(f0: i64, f1: i64) -> [i64; 6] {
    [f0, f0 + 1, f0 + 2, f1 - 2, f1 - 1, f1]
}

/// Removes the root's ground (X/Y) travel from the root and the `moved` bones, which inherit it.
/// Frames where the root is absent are left unchanged.
pub fn remove_root_travel(samples: &mut BTreeMap<i64, Bones>, root: &str, moved: &[String]) {
    for bones in samples.values_mut() {
        let Some(r) = bones.get(root).copied() else {
            continue;
        };
        let shift = [r.t[0], r.t[1], 0.0];
        for name in moved {
            if let Some(p) = bones.get_mut(name) {
                p.t = vsub(p.t, shift);
            }
        }
    }
}

/// Judges the cycle from samples at the frames of [`seam_frames`].
pub fn judge(
    samples: &BTreeMap<i64, Bones>,
    f0: i64,
    f1: i64,
    tol_deg: f64,
    tol_m: f64,
) -> Result<Judgement> {
    let at = |f: i64| {
        samples
            .get(&f)
            .with_context(|| format!("missing sample at frame {f}"))
    };
    let (p0, p1, n0, n1, m0, m1) = (
        at(f0)?,
        at(f1)?,
        at(f0 + 1)?,
        at(f1 - 1)?,
        at(f0 + 2)?,
        at(f1 - 2)?,
    );
    let get = |m: &Bones, k: &str| {
        m.get(k)
            .copied()
            .with_context(|| format!("bone {k:?} missing from a sample"))
    };
    let mut out = Judgement::default();
    for (bone, a0) in p0 {
        let a1 = get(p1, bone)?;
        let (rot, t) = (angle_deg(a0, &a1), vlen(vsub(a0.t, a1.t)));
        if rot > tol_deg || t > tol_m {
            out.pops.push(Pop {
                bone: bone.clone(),
                rot_deg: round_to(rot, 3),
                loc_m: round_to(t, 5),
            });
        }
        // signed velocities over the four frame steps around the seam (f1-2 .. f1 == f0 .. f0+2)
        let (v1, v2) = (
            angular_velocity(&get(m1, bone)?, &get(n1, bone)?),
            angular_velocity(&get(n1, bone)?, &a1),
        );
        let (v3, v4) = (
            angular_velocity(a0, &get(n0, bone)?),
            angular_velocity(&get(n0, bone)?, &get(m0, bone)?),
        );
        let (a_before, a_seam, a_after) = (vsub(v2, v1), vsub(v3, v2), vsub(v4, v3));
        let jerk = vlen(vsub(a_seam, vscale(vadd(a_before, a_after), 0.5)));
        let kink = jerk > tol_deg && jerk > vlen(a_before).max(vlen(a_after));
        // ease-out/ease-in at the seam: speed dips without the motion reversing
        let same_dir = vdot(v1, v2) > 0.0 && vdot(v2, v3) > 0.0 && vdot(v3, v4) > 0.0;
        let (lo, hi) = (vlen(v2).min(vlen(v3)), vlen(v1).min(vlen(v4)));
        let dip = same_dir && hi - lo > tol_deg && lo < 0.5 * hi;
        if kink || dip {
            out.hitches.push(Hitch {
                bone: bone.clone(),
                deg_per_frame_in: round_to(vlen(v2), 3),
                deg_per_frame_out: round_to(vlen(v3), 3),
                kind: if kink { "kink" } else { "dip" },
            });
        }
    }
    out.pops
        .sort_by(|a, b| (b.rot_deg + 100.0 * b.loc_m).total_cmp(&(a.rot_deg + 100.0 * a.loc_m)));
    out.hitches.sort_by(|a, b| {
        let da = (a.deg_per_frame_in - a.deg_per_frame_out).abs();
        let db = (b.deg_per_frame_in - b.deg_per_frame_out).abs();
        db.total_cmp(&da)
    });
    Ok(out)
}

/// Run the check in Blender and judge it. `--fix` runs a second pass only when the cycle pops,
/// then re-samples after keying and judges that result.
pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool, args: &LoopArgs) -> Result<Value> {
    args.validate()?;
    let go = |pass: Value| -> Result<Value> {
        expect_ok(run_program(
            exe,
            blend,
            user_prefs,
            &bpy::program(&pass, MAIN),
        )?)
    };
    let first_save = if args.fix { None } else { args.save.as_deref() };
    let first = go(args.pass(false, true, args.frame_pair(), first_save))?;
    let (object, action) = (text(&first, "object")?, text(&first, "action")?);
    let (f0, f1) = frame_pair(&first)?;
    let mut judged = judge_pass(&first, f0, f1, args)?;
    let mut fixed_curves = None;
    if args.fix && !judged.pops.is_empty() {
        let second = go(args.pass(true, true, Some((f0, f1)), args.save.as_deref()))?;
        fixed_curves = second.get("fixed_curves").and_then(Value::as_u64);
        judged = judge_pass(&second, f0, f1, args)?;
    } else if let (true, Some(path)) = (args.fix, args.save.as_deref()) {
        go(args.pass(false, false, Some((f0, f1)), Some(path)))?;
    }
    let mut out = report(&object, &action, (f0, f1), &judged);
    if let Some(n) = fixed_curves {
        out["fixed_curves"] = json!(n);
    }
    if let Some(path) = &args.save {
        out["saved"] = json!(path);
    }
    Ok(out)
}

/// Parses one pass's samples, removes root travel when requested, and judges them.
fn judge_pass(facts: &Value, f0: i64, f1: i64, args: &LoopArgs) -> Result<Judgement> {
    let mut samples = parse_samples(facts.get("samples").context("pass returned no samples")?)?;
    if let Some(root) = args.root_motion.as_deref() {
        let moved: Vec<String> = facts
            .get("moved")
            .and_then(Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(|n| n.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        remove_root_travel(&mut samples, root, &moved);
    }
    judge(&samples, f0, f1, args.tol_deg, args.tol_m)
}

fn report(object: &str, action: &str, frames: (i64, i64), j: &Judgement) -> Value {
    let pops: Vec<Value> = j
        .pops
        .iter()
        .take(10)
        .map(|p| json!({"bone": p.bone, "rot_deg": p.rot_deg, "loc_m": p.loc_m}))
        .collect();
    let hitches: Vec<Value> = j
        .hitches
        .iter()
        .take(10)
        .map(|h| json!({"bone": h.bone, "deg_per_frame_in": h.deg_per_frame_in, "deg_per_frame_out": h.deg_per_frame_out, "kind": h.kind}))
        .collect();
    let mut out = json!({
        "ok": true,
        "object": object,
        "action": action,
        "frames": [frames.0, frames.1],
        "loops": j.pops.is_empty(),
        "pops": pops,
        "hitches": hitches,
    });
    if !j.hitches.is_empty() {
        out["note"] = json!(
            "speed changes across the seam: match the tangents (Graph Editor, auto-clamped/cyclic) or re-pose frame 2/N-1"
        );
    }
    out
}

fn expect_ok(v: Value) -> Result<Value> {
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(v);
    }
    let msg = v
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("loop-check failed in Blender");
    bail!("{msg}")
}

fn text(v: &Value, key: &str) -> Result<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("pass returned no {key}"))
}

fn frame_pair(v: &Value) -> Result<(i64, i64)> {
    let f = v
        .get("frames")
        .and_then(Value::as_array)
        .context("pass returned no frames")?;
    match (
        f.first().and_then(Value::as_i64),
        f.get(1).and_then(Value::as_i64),
    ) {
        (Some(a), Some(b)) => Ok((a, b)),
        _ => Err(anyhow!("pass returned malformed frames")),
    }
}

fn nums<const N: usize>(v: Option<&Value>) -> Result<[f64; N]> {
    let items = v
        .and_then(Value::as_array)
        .context("expected a number array")?;
    let vals: Vec<f64> = items
        .iter()
        .map(|x| x.as_f64().context("expected a number"))
        .collect::<Result<_>>()?;
    vals.try_into()
        .map_err(|v: Vec<f64>| anyhow!("expected {N} numbers, got {}", v.len()))
}

fn parse_samples(v: &Value) -> Result<BTreeMap<i64, Bones>> {
    let frames = v.as_object().context("samples must be an object")?;
    let mut out = BTreeMap::new();
    for (key, bones) in frames {
        let frame: i64 = key
            .parse()
            .with_context(|| format!("bad frame key {key:?}"))?;
        let bones = bones.as_object().context("bones must be an object")?;
        let mut map = Bones::new();
        for (name, p) in bones {
            map.insert(
                name.clone(),
                Pose {
                    q: nums(p.get("q"))?,
                    t: nums(p.get("t"))?,
                },
            );
        }
        out.insert(frame, map);
    }
    Ok(out)
}

/// Blender-side program: resolves the action, optionally keys the first-frame values onto the last
/// frame, samples the seam poses (armature space, or the object matrix), and optionally saves.
const MAIN: &str = r##"
object_mode()
from bpy_extras import anim_utils

def pose_of(m):
    q = m.to_quaternion()
    t = m.translation
    return {"q": [q.w, q.x, q.y, q.z], "t": [t.x, t.y, t.z]}

def sample(ob, f):
    bpy.context.scene.frame_set(f)
    if ob.type != "ARMATURE":
        return {"<object>": pose_of(ob.matrix_world)}
    return {pb.name: pose_of(pb.matrix) for pb in ob.pose.bones}

def resolve(A):
    ob = bpy.data.objects[A["object"]]
    if A["action"]:
        ob.animation_data_create()
        ob.animation_data.action = bpy.data.actions[A["action"]]
        if ob.animation_data.action_slot is None:
            ob.animation_data.action_slot = next(iter(ob.animation_data.action_suitable_slots), None)
    ad = ob.animation_data
    if ad is None or ad.action is None:
        raise ValueError(f"{ob.name} has no action")
    return ob, ad, ad.action

def ground_axes(ob, root):
    if not root or ob.type != "ARMATURE":
        return set()
    ml = ob.data.bones[root].matrix_local.to_3x3()
    return {i for i in range(3) if abs(ml.col[i].normalized().z) < 0.5}

def apply_fix(ob, ad, act, f0, f1, root):
    cb = anim_utils.action_get_channelbag_for_slot(act, ad.action_slot)
    ground = ground_axes(ob, root)
    n = 0
    for fc in cb.fcurves:
        if root and fc.data_path == f'pose.bones["{root}"].location' and fc.array_index in ground:
            continue
        fc.keyframe_points.insert(f1, fc.evaluate(f0), options={"REPLACE", "FAST"})
        fc.update()
        n += 1
    return n

def run(A):
    ob, ad, act = resolve(A)
    f0, f1 = A["frames"] if A["frames"] else [int(round(v)) for v in act.frame_range]
    res = {"object": ob.name, "action": act.name, "frames": [f0, f1]}
    if A["fix"]:
        res["fixed_curves"] = apply_fix(ob, ad, act, f0, f1, A["root"])
    if A["sample"]:
        seam = [f0, f0 + 1, f0 + 2, f1 - 2, f1 - 1, f1]
        res["samples"] = {str(f): sample(ob, f) for f in seam}
        if A["root"] and ob.type == "ARMATURE" and A["root"] in ob.pose.bones:
            pb = ob.pose.bones[A["root"]]
            res["moved"] = [pb.name] + [c.name for c in pb.children_recursive]
    bpy.context.scene.frame_set(f0)
    return res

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

    /// Rotation of `deg` about Z, no translation.
    fn zrot(deg: f64) -> Pose {
        let h = deg.to_radians() / 2.0;
        Pose {
            q: [h.cos(), 0.0, 0.0, h.sin()],
            t: [0.0; 3],
        }
    }

    /// Single bone `B` at the given Z angles (degrees), keyed by frame.
    fn bone_samples(angles: &[(i64, f64)]) -> BTreeMap<i64, Bones> {
        angles
            .iter()
            .map(|&(f, d)| (f, Bones::from([("B".to_string(), zrot(d))])))
            .collect()
    }

    #[test]
    fn seam_is_three_frames_each_side() {
        assert_eq!(seam_frames(0, 10), [0, 1, 2, 8, 9, 10]);
    }

    #[test]
    fn still_cycle_has_no_pops_or_hitches() -> Result<()> {
        let s = bone_samples(&[(0, 0.0), (1, 0.0), (2, 0.0), (8, 0.0), (9, 0.0), (10, 0.0)]);
        assert_eq!(judge(&s, 0, 10, 0.5, 0.001)?, Judgement::default());
        Ok(())
    }

    #[test]
    fn end_pose_drift_is_a_pop_with_angle() -> Result<()> {
        let s = bone_samples(&[(0, 0.0), (1, 0.0), (2, 0.0), (8, 0.0), (9, 0.0), (10, 5.0)]);
        let j = judge(&s, 0, 10, 0.5, 0.001)?;
        assert_eq!(j.pops.len(), 1);
        assert_eq!(j.pops[0].bone, "B");
        assert!(
            (j.pops[0].rot_deg - 5.0).abs() < 1e-3,
            "{}",
            j.pops[0].rot_deg
        );
        Ok(())
    }

    #[test]
    fn speed_jump_across_the_seam_is_a_kink() -> Result<()> {
        // ends match (no pop); 1 deg/frame before the seam, 2 deg/frame after it
        let s = bone_samples(&[(0, 0.0), (1, 2.0), (2, 4.0), (8, -1.0), (9, 0.0), (10, 0.0)]);
        let j = judge(&s, 0, 10, 0.5, 0.001)?;
        assert!(j.pops.is_empty());
        assert_eq!(j.hitches.len(), 1);
        assert_eq!(j.hitches[0].bone, "B");
        assert_eq!(j.hitches[0].kind, "kink");
        assert_eq!(j.hitches[0].deg_per_frame_in, 0.0);
        assert_eq!(j.hitches[0].deg_per_frame_out, 2.0);
        Ok(())
    }

    #[test]
    fn slowing_into_the_seam_is_a_dip() -> Result<()> {
        // speed 4 -> 1 -> [seam] -> 1 -> 4 deg/frame, same direction, ends equal
        let s = bone_samples(&[
            (0, 0.0),
            (1, 1.0),
            (2, 5.0),
            (8, -5.0),
            (9, -1.0),
            (10, 0.0),
        ]);
        let j = judge(&s, 0, 10, 0.5, 0.001)?;
        assert!(j.pops.is_empty());
        assert_eq!(j.hitches.len(), 1);
        assert_eq!(j.hitches[0].kind, "dip");
        Ok(())
    }

    #[test]
    fn root_travel_removal_clears_pops_for_root_motion() -> Result<()> {
        let pose = |x: f64| {
            Bones::from([
                (
                    "R".to_string(),
                    Pose {
                        q: [1.0, 0.0, 0.0, 0.0],
                        t: [x, 0.0, 0.0],
                    },
                ),
                (
                    "H".to_string(),
                    Pose {
                        q: [1.0, 0.0, 0.0, 0.0],
                        t: [0.2 + x, 0.0, 0.0],
                    },
                ),
            ])
        };
        let mut s: BTreeMap<i64, Bones> = [0, 1, 2].into_iter().map(|f| (f, pose(0.0))).collect();
        s.extend([8, 9, 10].into_iter().map(|f| (f, pose(1.0))));
        assert_eq!(judge(&s, 0, 10, 0.5, 0.001)?.pops.len(), 2);
        remove_root_travel(&mut s, "R", &["R".to_string(), "H".to_string()]);
        assert!(judge(&s, 0, 10, 0.5, 0.001)?.pops.is_empty());
        Ok(())
    }

    #[test]
    fn missing_seam_sample_is_an_error() {
        let s = bone_samples(&[(0, 0.0)]);
        assert!(judge(&s, 0, 10, 0.5, 0.001).is_err());
    }

    #[test]
    fn validate_rejects_reversed_frames_and_negative_tolerance() {
        let base = LoopArgs {
            object: "RIG".into(),
            action: None,
            frames: None,
            tol_deg: 0.5,
            tol_m: 0.001,
            root_motion: None,
            fix: false,
            save: None,
        };
        assert!(base.validate().is_ok());
        assert!(
            LoopArgs {
                frames: Some(vec![10, 1]),
                ..base.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            LoopArgs {
                tol_deg: -1.0,
                ..base
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn parses_blender_sample_shape() -> Result<()> {
        let v = json!({"10": {"B": {"q": [1.0, 0.0, 0.0, 0.0], "t": [0.5, 0.0, 0.0]}}});
        let s = parse_samples(&v)?;
        assert_eq!(s[&10]["B"].t, [0.5, 0.0, 0.0]);
        Ok(())
    }
}
