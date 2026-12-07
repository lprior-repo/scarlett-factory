//! `kit-check`: modular kit pieces must snap together. Blender measures each mesh (transforms,
//! bounds, open-edge verts, texel areas); Rust judges footprint, pivot, seams, prefix and texel
//! density against the kit median.

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

use crate::bpy;
use crate::round_to;
use crate::runner::run_program;

pub type V3 = [f64; 3];

#[derive(Debug, Clone, clap::Args)]
pub struct KitArgs {
    /// Objects to check (default: selected meshes, else all visible meshes).
    #[arg(long, num_args = 1..)]
    pub objects: Vec<String>,
    /// Grid spacing (m).
    #[arg(long, default_value_t = 0.5)]
    pub grid: f64,
    /// Pivot convention.
    #[arg(long, default_value = "corner", value_parser = ["corner", "bottom-center", "center"])]
    pub pivot: String,
    /// Texture px for texel density.
    #[arg(long, default_value_t = 2048)]
    pub texture: u32,
    /// Tolerance (m).
    #[arg(long, default_value_t = 0.001)]
    pub tol: f64,
    /// Required object name prefix ('' disables).
    #[arg(long, default_value = "SM_")]
    pub prefix: String,
    /// Apply rotation+scale and move origins to the pivot before checking.
    #[arg(long)]
    pub fix: bool,
    /// Save the .blend after checking.
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl KitArgs {
    pub fn validate(&self) -> Result<()> {
        if self.grid <= 0.0 {
            bail!("--grid must be positive");
        }
        if self.tol < 0.0 {
            bail!("--tol must be non-negative");
        }
        Ok(())
    }

    fn program_args(&self) -> Value {
        json!({
            "objects": self.objects,
            "fix": self.fix,
            "pivot": self.pivot,
            "save": self.save.as_ref().map(|p| p.display().to_string()),
        })
    }
}

/// Offset from the mesh origin to the chosen pivot of a bounding box.
pub fn pivot_target(lo: V3, hi: V3, pivot: &str) -> V3 {
    if pivot == "corner" {
        return lo;
    }
    let c = [
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    ];
    if pivot == "bottom-center" {
        [c[0], c[1], lo[2]]
    } else {
        c
    }
}

fn on_grid(v: f64, grid: f64, tol: f64) -> bool {
    (v / grid - (v / grid).round()).abs() * grid <= tol
}

/// Texel density (px/m) from summed 3D and UV triangle areas; None when either is empty.
pub fn texel_density(area3: f64, area2: f64, texture: f64) -> Option<f64> {
    (area3 > 0.0 && area2 > 0.0).then(|| (area2 / area3).sqrt() * texture)
}

fn v3(v: &Value) -> Result<V3> {
    match v.as_array() {
        Some(a) if a.len() == 3 => Ok([
            a[0].as_f64().unwrap_or(0.0),
            a[1].as_f64().unwrap_or(0.0),
            a[2].as_f64().unwrap_or(0.0),
        ]),
        _ => bail!("expected a 3-vector, got {v}"),
    }
}

/// Judge one measured piece. Returns its report and texel density (if UVs exist).
fn judge(facts: &Value, args: &KitArgs) -> Result<(Map<String, Value>, Option<f64>)> {
    let (grid, tol) = (args.grid, args.tol);
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let loc = v3(&facts["loc"])?;
    let scl = v3(&facts["scl"])?;
    let lo = v3(&facts["lo"])?;
    let hi = v3(&facts["hi"])?;
    let rot_rad = facts["rot_rad"].as_f64().unwrap_or(0.0);
    let dims = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];

    if scl.iter().any(|s| (s - 1.0).abs() > 1e-4) {
        errors.push(format!("unapplied scale {:?}", scl.map(|s| round_to(s, 3))));
    }
    if rot_rad > 1e-4 {
        errors.push(format!(
            "unapplied rotation {} deg",
            round_to(rot_rad.to_degrees(), 2)
        ));
    }

    // Lengths must tile; anything thinner than one cell is a thickness (walls, trims) and may be off-grid.
    let bad_footprint = dims[..2]
        .iter()
        .any(|&d| d >= grid - tol && !on_grid(d, grid, tol));
    if bad_footprint {
        errors.push(format!(
            "footprint {:?} m is not a multiple of the {grid} m grid",
            dims.map(|d| round_to(d, 4))
        ));
    }
    if !on_grid(dims[2], grid, tol) {
        warnings.push(format!(
            "height {} m is off-grid (fine for props, not for walls)",
            round_to(dims[2], 4)
        ));
    }

    let tgt = pivot_target(lo, hi, &args.pivot);
    if tgt.iter().map(|t| t * t).sum::<f64>().sqrt() > tol {
        errors.push(format!(
            "pivot is not at the {}: offset {:?} m (--fix)",
            args.pivot,
            tgt.map(|t| round_to(t, 4))
        ));
    }
    if !(on_grid(loc[0], grid, tol) && on_grid(loc[1], grid, tol)) {
        warnings.push(format!(
            "placed off-grid at {:?}",
            loc.map(|t| round_to(t, 4))
        ));
    }

    // A flat tile's Z faces would contain every vertex, so only axes with extent count as outer.
    let axes: Vec<usize> = (0..3).filter(|&i| dims[i] > tol).collect();
    let boundary: Vec<V3> = match facts["boundary"].as_array() {
        Some(a) => a.iter().map(v3).collect::<Result<_>>()?,
        None => Vec::new(),
    };
    let on_outer = |c: &V3| {
        axes.iter()
            .any(|&i| (c[i] - lo[i]).abs() <= tol || (c[i] - hi[i]).abs() <= tol)
    };
    let inner = boundary.iter().filter(|c| !on_outer(c)).count();
    let seam: Vec<&V3> = boundary.iter().filter(|c| on_outer(c)).collect();
    if inner > 0 {
        errors.push(format!(
            "{inner} open-edge verts inside the piece (holes; seams must lie on its outer faces)"
        ));
    }
    let seam_ok = seam.iter().all(|c| {
        (0..2).all(|i| {
            let on_plane = (c[i] - lo[i]).abs() <= tol || (c[i] - hi[i]).abs() <= tol;
            on_plane || on_grid(c[i], grid, tol)
        })
    });
    if !seam_ok {
        warnings.push("seam verts off the grid: neighbours won't weld".into());
    }

    let name = facts["name"].as_str().unwrap_or_default();
    if !args.prefix.is_empty() && !name.starts_with(&args.prefix) {
        warnings.push(format!("name lacks {:?} prefix", args.prefix));
    }

    let td = if facts["has_uv"].as_bool().unwrap_or(false) {
        texel_density(
            facts["area3"].as_f64().unwrap_or(0.0),
            facts["area2"].as_f64().unwrap_or(0.0),
            args.texture as f64,
        )
    } else {
        None
    };
    if td.is_none() {
        warnings.push("no UVs".into());
    }

    let mut piece = Map::new();
    piece.insert("dims_m".into(), json!(dims.map(|d| round_to(d, 4))));
    piece.insert("tris".into(), facts["tris"].clone());
    piece.insert(
        "texel_px_per_m".into(),
        json!(td.filter(|t| *t != 0.0).map(|t| round_to(t, 1))),
    );
    piece.insert("errors".into(), json!(errors));
    piece.insert("warnings".into(), json!(warnings));
    Ok((piece, td))
}

/// Judge every measured piece, then flag texel density more than 25% off the kit median.
pub fn assemble(facts: &Value, args: &KitArgs) -> Result<Value> {
    let objs = facts["pieces"].as_array().cloned().unwrap_or_default();
    let mut pieces = Map::new();
    let mut tds: Vec<(String, f64)> = Vec::new();
    for o in &objs {
        let name = o["name"].as_str().unwrap_or_default().to_string();
        let (piece, td) = judge(o, args)?;
        if let Some(t) = td {
            tds.push((name.clone(), t));
        }
        pieces.insert(name, Value::Object(piece));
    }
    if tds.len() > 1 {
        let mut sorted: Vec<f64> = tds.iter().map(|(_, t)| *t).collect();
        sorted.sort_by(f64::total_cmp);
        let mid = sorted.len() / 2;
        let med = if sorted.len().is_multiple_of(2) {
            (sorted[mid - 1] + sorted[mid]) / 2.0
        } else {
            sorted[mid]
        };
        for (name, td) in &tds {
            if (td - med).abs() / med > 0.25
                && let Some(Value::Object(p)) = pieces.get_mut(name)
                && let Some(Value::Array(w)) = p.get_mut("warnings")
            {
                w.push(json!(format!(
                    "texel density {} px/m vs kit median {} (>25% off)",
                    round_to(*td, 0),
                    round_to(med, 0)
                )));
            }
        }
    }
    let pass = pieces
        .values()
        .all(|p| p["errors"].as_array().is_none_or(|e| e.is_empty()));
    Ok(json!({
        "ok": true,
        "pass": pass,
        "grid_m": args.grid,
        "pivot": args.pivot,
        "fixed": args.fix,
        "pieces": pieces,
    }))
}

/// Run the measurement program in Blender, then judge its facts in Rust.
pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool, args: &KitArgs) -> Result<Value> {
    args.validate()?;
    let program = bpy::program(&args.program_args(), BODY);
    let facts = run_program(exe, blend, user_prefs, &program)?;
    assemble(&facts, args)
}

/// Blender-side program: optionally applies rotation/scale and moves origins to the pivot,
/// then measures each mesh.
const BODY: &str = r##"
import math

object_mode()

def _pivot(lo, hi, pivot):
    if pivot == "corner":
        return Vector(lo)
    c = (Vector(lo) + Vector(hi)) / 2
    return Vector((c.x, c.y, lo[2])) if pivot == "bottom-center" else c

def fix(ob, pivot):
    me = ob.data
    loc, rot, scl = ob.matrix_world.decompose()
    me.transform(Matrix.LocRotScale(None, rot, scl))
    ob.matrix_world = Matrix.Translation(loc)
    co = _np.empty(len(me.vertices) * 3, _np.float32).reshape(-1, 3)
    me.vertices.foreach_get("co", co.reshape(-1))
    off = _pivot(co.min(0), co.max(0), pivot)
    me.transform(Matrix.Translation(-off))
    ob.location = loc + off
    me.update()

def texel_areas(ob):
    me = ob.data
    if not me.uv_layers:
        return None
    me.calc_loop_triangles()
    uv = me.uv_layers.active.uv
    mw = ob.matrix_world
    a3 = a2 = 0.0
    for t in me.loop_triangles:
        p = [mw @ me.vertices[v].co for v in t.vertices]
        q = [Vector((*uv[li].vector, 0)) for li in t.loops]
        a3 += (p[1] - p[0]).cross(p[2] - p[0]).length / 2
        a2 += (q[1] - q[0]).cross(q[2] - q[0]).length / 2
    return a3, a2

names = A.get("objects") or []
if names:
    missing = [n for n in names if n not in bpy.data.objects]
    if missing:
        raise KeyError(f"objects not found: {missing}")
    objs = [bpy.data.objects[n] for n in names]
else:
    pool = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    objs = [o for o in pool if o.select_get()] or [o for o in pool if o.visible_get()]
objs = [o for o in objs if o.type == "MESH"]

pieces = []
for ob in objs:
    if A["fix"]:
        fix(ob, A["pivot"])
    loc, rot, scl = ob.matrix_world.decompose()
    me = ob.data
    co = _np.empty(len(me.vertices) * 3, _np.float32)
    me.vertices.foreach_get("co", co)
    co = co.reshape(-1, 3)
    bm = bmesh.new()
    bm.from_mesh(me)
    open_v = {v for ed in bm.edges if ed.is_boundary for v in ed.verts}
    boundary = [[float(x) for x in v.co] for v in open_v]
    bm.free()
    me.calc_loop_triangles()
    ta = texel_areas(ob)
    pieces.append({
        "name": ob.name,
        "loc": [float(x) for x in loc],
        "scl": [float(x) for x in scl],
        "rot_rad": float(rot.angle),
        "lo": [float(x) for x in co.min(0)],
        "hi": [float(x) for x in co.max(0)],
        "boundary": boundary,
        "tris": len(me.loop_triangles),
        "has_uv": ta is not None,
        "area3": ta[0] if ta else 0.0,
        "area2": ta[1] if ta else 0.0,
    })

if A.get("save"):
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
emit({"pieces": pieces})
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> KitArgs {
        KitArgs {
            objects: vec![],
            grid: 0.5,
            pivot: "corner".into(),
            texture: 2048,
            tol: 0.001,
            prefix: "SM_".into(),
            fix: false,
            save: None,
        }
    }

    fn piece(name: &str, lo: V3, hi: V3, boundary: Vec<V3>) -> Value {
        json!({
            "name": name, "loc": lo, "scl": [1.0, 1.0, 1.0], "rot_rad": 0.0,
            "lo": lo, "hi": hi, "boundary": boundary, "tris": 12,
            "has_uv": true, "area3": 4.0, "area2": 1.0,
        })
    }

    #[test]
    fn clean_corner_pivot_piece_passes() {
        let p = piece("SM_Wall_4m", [0.0, 0.0, 0.0], [4.0, 0.2, 3.0], vec![]);
        let out = assemble(&json!({"pieces": [p]}), &args()).unwrap_or_default();
        assert_eq!(out["pass"], true);
        assert!(
            out["pieces"]["SM_Wall_4m"]["errors"]
                .as_array()
                .is_some_and(|e| e.is_empty())
        );
    }

    #[test]
    fn off_grid_footprint_and_offset_pivot_fail() {
        let p = piece("SM_Odd", [0.1, 0.0, 0.0], [1.3, 0.5, 1.0], vec![]);
        let out = assemble(&json!({"pieces": [p]}), &args()).unwrap_or_default();
        assert_eq!(out["pass"], false);
        let errs = out["pieces"]["SM_Odd"]["errors"].to_string();
        assert!(errs.contains("footprint"), "{errs}");
        assert!(errs.contains("pivot is not at the corner"), "{errs}");
    }

    #[test]
    fn interior_open_edge_is_a_hole_error() {
        let p = piece(
            "SM_Holey",
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            vec![[0.5, 0.5, 0.5]],
        );
        let out = assemble(&json!({"pieces": [p]}), &args()).unwrap_or_default();
        assert!(
            out["pieces"]["SM_Holey"]["errors"]
                .to_string()
                .contains("open-edge verts inside")
        );
    }

    #[test]
    fn prefix_and_texel_outlier_warn() {
        let a = piece("Wall", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0], vec![]);
        let mut b = piece("SM_Two", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0], vec![]);
        b["area2"] = json!(4.0);
        let mut c = piece("SM_Three", [0.0, 0.0, 0.0], [1.0, 1.0, 1.0], vec![]);
        c["area2"] = json!(1.0);
        let out = assemble(&json!({"pieces": [a, b, c]}), &args()).unwrap_or_default();
        assert!(
            out["pieces"]["Wall"]["warnings"]
                .to_string()
                .contains("name lacks")
        );
        assert!(
            out["pieces"]["SM_Two"]["warnings"]
                .to_string()
                .contains("kit median")
        );
    }

    #[test]
    fn texel_density_needs_both_areas() {
        assert_eq!(texel_density(0.0, 1.0, 2048.0), None);
        assert_eq!(texel_density(4.0, 1.0, 2048.0), Some(1024.0));
    }

    #[test]
    fn pivot_targets() {
        let lo = [0.0, 0.0, 0.0];
        let hi = [2.0, 4.0, 6.0];
        assert_eq!(pivot_target(lo, hi, "center"), [1.0, 2.0, 3.0]);
        assert_eq!(pivot_target(lo, hi, "bottom-center"), [1.0, 2.0, 0.0]);
        assert_eq!(pivot_target(lo, hi, "corner"), lo);
    }
}
