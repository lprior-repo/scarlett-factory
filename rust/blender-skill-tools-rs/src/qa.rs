//! `qa-check`: mesh/asset QA (z-fighting, detached parts, normals, topology, transforms, UVs, weights,
//! materials). Blender measures each object and reports raw facts (topology counts, UV stats,
//! coplanar and back-to-back triangle pairs, floating and enclosed islands). Rust judges them:
//! the per-profile severity table, tri limits, ground height and the error/warning lists.
//!
//! Residual: the measurement body (`BODY`) is Blender-side Python, because bmesh, BVH trees and
//! the evaluated depsgraph exist only in `bpy`. It is not a native port.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

use crate::bpy;
use crate::pyrepr;
use crate::round_to;
use crate::runner::run_program;

pub const PROFILES: [&str; 4] = ["game", "render", "print", "roblox"];

/// Check keys in `PROFILE_SEVERITY` column order.
pub const KEYS: [&str; 13] = [
    "zf", "fl", "inv", "inc", "nm", "bd", "dg", "dup", "ng", "sc", "uv", "wt", "mt",
];

/// Per profile, one char per `KEYS` entry: `e` error, `w` warning, `-` not checked.
pub fn profile_row(profile: &str) -> Option<&'static str> {
    Some(match profile {
        "game" => "eeeew-ewweeee",
        "render" => "eeww--ww-wwwe",
        "print" => "eeeeeeee-w---",
        "roblox" => "eeeewweweeeee",
        _ => return None,
    })
}

/// Triangle budget per profile (error when exceeded).
pub fn tri_limit(profile: &str) -> Option<u64> {
    (profile == "roblox").then_some(20000)
}

#[derive(Debug, Clone, Args)]
pub struct QaArgs {
    /// Objects of ONE asset (checked together: islands far from all others count as floating).
    #[arg(long, num_args = 1..)]
    pub objects: Vec<String>,
    /// Severity profile.
    #[arg(long, default_value = "game", value_parser = PROFILES)]
    pub profile: String,
    /// Z-fight plane distance (m).
    #[arg(long, default_value_t = 0.001)]
    pub eps: f64,
    /// Contact tolerance for detached parts (m).
    #[arg(long, default_value_t = 0.002)]
    pub tol: f64,
    /// Ignore modifiers (check the base mesh).
    #[arg(long)]
    pub no_modifiers: bool,
    /// Skip the z-fighting and floating checks above this many triangles.
    #[arg(long, default_value_t = 300000)]
    pub max_tris: u64,
    /// Skip UV checks.
    #[arg(long = "no-uv", action = clap::ArgAction::SetFalse, default_value_t = true)]
    pub uv: bool,
}

impl QaArgs {
    pub fn validate(&self) -> Result<()> {
        if self.eps < 0.0 || self.tol < 0.0 {
            bail!("--eps and --tol must be non-negative");
        }
        if profile_row(&self.profile).is_none() {
            bail!("unknown profile {:?}", self.profile);
        }
        Ok(())
    }

    fn program_args(&self) -> Value {
        json!({
            "objects": self.objects,
            "eps": self.eps,
            "tol": self.tol,
            "no_modifiers": self.no_modifiers,
            "max_tris": self.max_tris,
            "uv": self.uv,
        })
    }
}

/// Error and warning lists being built, with the profile's severity applied to each keyed flag.
#[derive(Default)]
pub struct Judge {
    row: &'static str,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Judge {
    pub fn new(profile: &str) -> Self {
        Self {
            row: profile_row(profile).unwrap_or("-------------"),
            ..Self::default()
        }
    }

    /// Route a keyed finding by the profile: errors, warnings, or dropped when the check is off.
    pub fn flag(&mut self, key: &str, msg: String) {
        let Some(i) = KEYS.iter().position(|k| *k == key) else {
            return;
        };
        match self.row.as_bytes().get(i) {
            Some(b'e') => self.errors.push(msg),
            Some(b'w') => self.warnings.push(msg),
            _ => {}
        }
    }
}

/// Judge one object's measured metrics in the order the checks are reported.
pub fn judge_object(j: &mut Judge, name: &str, m: &Value, profile: &str, uv: bool) {
    let s_raw: Vec<f64> = m["scale_raw"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if s_raw.iter().any(|x| (x - 1.0).abs() > 1e-4) {
        j.flag(
            "sc",
            format!("{name}: unapplied scale {}", py_list_f64(&m["scale"])),
        );
    }
    if m["neg_scale"].as_bool() == Some(true) {
        j.errors
            .push(format!("{name}: negative scale (flips normals on export)"));
    }
    for issue in m["material_issues"].as_array().into_iter().flatten() {
        let msg = issue["msg"].as_str().unwrap_or_default().to_string();
        if issue["err"].as_bool() == Some(true) {
            j.flag("mt", msg);
        } else {
            j.warnings.push(msg);
        }
    }
    let count = |k: &str| m[k].as_u64().unwrap_or(0);
    if m.get("unweighted_verts").is_some() {
        if count("unweighted_verts") > 0 {
            j.flag(
                "wt",
                format!(
                    "{name}: {} verts with no deform weights",
                    count("unweighted_verts")
                ),
            );
        }
        if count("verts_over_4_influences") > 0 {
            j.flag(
                "wt",
                format!(
                    "{name}: {} verts with >4 bone influences",
                    count("verts_over_4_influences")
                ),
            );
        }
    }
    if uv {
        judge_uv(j, name, m, profile);
    }
    if count("inside_out_islands") > 0 {
        j.flag(
            "inv",
            format!(
                "{name}: {} closed parts with normals pointing inward",
                count("inside_out_islands")
            ),
        );
    }
    if count("inconsistent_normals_edges") > 0 {
        j.flag(
            "inc",
            format!(
                "{name}: {} edges with inconsistent face winding",
                count("inconsistent_normals_edges")
            ),
        );
    }
    if count("nonmanifold_edges") > 0 || count("wire_edges") > 0 {
        j.flag(
            "nm",
            format!(
                "{name}: non-manifold edges={} wire={}",
                count("nonmanifold_edges"),
                count("wire_edges")
            ),
        );
    }
    if count("boundary_edges") > 0 {
        j.flag(
            "bd",
            format!(
                "{name}: {} open boundary edges (not watertight)",
                count("boundary_edges")
            ),
        );
    }
    if count("degenerate_faces") > 0 || count("zero_length_edges") > 0 {
        j.flag(
            "dg",
            format!(
                "{name}: degenerate faces={} zero-len edges={}",
                count("degenerate_faces"),
                count("zero_length_edges")
            ),
        );
    }
    if count("duplicate_verts") > 0 || count("loose_verts") > 0 {
        j.flag(
            "dup",
            format!(
                "{name}: duplicate verts={} loose verts={}",
                count("duplicate_verts"),
                count("loose_verts")
            ),
        );
    }
    if count("ngons") > 0 {
        j.flag("ng", format!("{name}: {} n-gons", count("ngons")));
    }
    if let Some(lim) = tri_limit(profile).filter(|&l| count("tris") > l) {
        j.errors.push(format!(
            "{name}: {} tris > {profile} limit {lim}",
            count("tris")
        ));
    }
}

fn judge_uv(j: &mut Judge, name: &str, m: &Value, profile: &str) {
    let maps = m["uv_maps"].as_u64().unwrap_or(0);
    if maps == 0 {
        j.flag("uv", format!("{name}: no UV map"));
        return;
    }
    let zero = m["uv_zero_area_faces"].as_u64().unwrap_or(0);
    if zero > 0 {
        j.flag("uv", format!("{name}: {zero} zero-area UV faces"));
    }
    let oob = m["uv_oob_pct"].as_f64().unwrap_or(0.0);
    if oob > 0.0 && profile == "roblox" {
        j.flag("uv", format!("{name}: {oob:?}% UVs outside 0-1"));
    }
    let overlap = m["uv_overlap_pct"].as_f64().unwrap_or(0.0);
    if overlap > 5.0 {
        j.warnings.push(format!(
            "{name}: ~{overlap:?}% UV overlap (ok only if mirrored/stacked on purpose; bakes break)"
        ));
    }
}

/// Python-style list of floats (`[1.0, 2.0]`) for report text.
pub fn py_list_f64(v: &Value) -> String {
    let items: Vec<String> = v
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| py_float(x.as_f64().unwrap_or(0.0)))
        .collect();
    format!("[{}]", items.join(", "))
}

/// CPython `repr(float)`: shortest round-trip digits; scientific outside `1e-4 <= |x| < 1e16`
/// with a signed, at-least-two-digit exponent (`1e-05`, `1e+16`).
fn py_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.into();
    }
    let sci = format!("{x:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if (-4..16).contains(&exp) {
        return format!("{x:?}");
    }
    let sign = if exp < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exp.abs())
}

/// Z-fight and back-to-back pairs grouped by where they occur, most frequent first (top 20).
pub fn describe_pairs(labels: &[String]) -> Vec<(String, u64)> {
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    for l in labels {
        *counts.entry(l.as_str()).or_default() += 1;
    }
    let mut out: Vec<(String, u64)> = counts
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(20);
    out
}

/// Assemble the report from Blender's facts. `facts` is the body's JSON output.
pub fn assemble(facts: &Value, args: &QaArgs) -> Value {
    let profile = args.profile.as_str();
    let mut j = Judge::new(profile);
    let empty = Map::new();
    let objects = facts["objects"].as_object().unwrap_or(&empty);
    for (name, m) in objects {
        judge_object(&mut j, name, m, profile, args.uv);
    }
    let skipped = facts["geometry_skipped"].as_bool() == Some(true);
    let zf = describe_pairs(&string_list(&facts["zf_labels"]));
    let contact = describe_pairs(&string_list(&facts["contact_labels"]));
    let floating = facts["floating"].as_array().cloned().unwrap_or_default();
    let enclosed = facts["enclosed"].as_array().cloned().unwrap_or_default();
    if skipped {
        j.warnings.push(format!(
            "{} tris > max_tris {}: z-fighting/floating checks skipped",
            facts["tri_count"].as_u64().unwrap_or(0),
            args.max_tris
        ));
    } else {
        for z in &zf {
            j.flag(
                "zf",
                format!(
                    "z-fighting: {} ({} overlapping coplanar tri pairs)",
                    z.0, z.1
                ),
            );
        }
        for c in &contact {
            j.warnings.push(format!(
                "hidden back-to-back faces: {} ({} pairs) - delete to save tris",
                c.0, c.1
            ));
        }
        for f in &floating {
            j.flag(
                "fl",
                format!(
                    "floating/detached part in {} ({} verts at {})",
                    f["object"].as_str().unwrap_or_default(),
                    f["island_verts"].as_u64().unwrap_or(0),
                    py_list_f64(&f["center"])
                ),
            );
        }
        if !enclosed.is_empty() {
            let names: Vec<String> = enclosed
                .iter()
                .take(5)
                .map(|e| e["object"].as_str().unwrap_or_default().to_string())
                .collect();
            j.warnings.push(format!(
                "{} parts fully enclosed, not touching (eyes/internals?): {}",
                enclosed.len(),
                pyrepr::list_repr(&names)
            ));
        }
    }
    let ground = facts["min_z"].as_f64().map(|z| round_to(z, 4));
    if let Some(g) = ground.filter(|g| g.abs() > args.tol.max(1e-3)) {
        j.warnings.push(format!(
            "asset lowest point z={g:?} (not resting on ground plane z=0)"
        ));
    }
    let zf_out: Vec<Value> = zf
        .iter()
        .map(|(w, n)| json!({"where": w, "tri_pairs": n}))
        .collect();
    let contact_out: Vec<Value> = contact
        .iter()
        .map(|(w, n)| json!({"where": w, "tri_pairs": n}))
        .collect();
    let pass = j.errors.is_empty();
    // Judge-only intermediates stay out of the report, matching the original schema.
    let report_objects: Map<String, Value> = objects
        .iter()
        .map(|(name, m)| {
            let mut m = m.clone();
            if let Some(o) = m.as_object_mut() {
                for key in ["material_issues", "neg_scale", "scale_raw"] {
                    o.remove(key);
                }
            }
            (name.clone(), m)
        })
        .collect();
    json!({
        "ok": true,
        "pass": pass,
        "errors": j.errors,
        "warnings": j.warnings,
        "ground_z": ground,
        "zfighting": if skipped { Vec::new() } else { zf_out },
        "floating": if skipped { Vec::new() } else { floating },
        "enclosed": if skipped { Vec::new() } else { enclosed },
        "back_to_back": if skipped { Vec::new() } else { contact_out },
        "objects": report_objects,
    })
}

fn string_list(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool, args: &QaArgs) -> Result<Value> {
    let facts = run_program(
        exe,
        blend,
        user_prefs,
        &bpy::program(&args.program_args(), BODY),
    )?;
    Ok(assemble(&facts, args))
}

/// Blender-side measurement. Emits raw facts only; severities and messages are judged in Rust.
const BODY: &str = r##"
import math
import os
from collections import Counter, defaultdict
import bmesh
import numpy as np
from mathutils import Vector
from mathutils.bvhtree import BVHTree
from mathutils.kdtree import KDTree

DATA_INPUTS = {"Roughness", "Metallic", "Normal", "Alpha", "Specular IOR Level", "Coat Weight", "Coat Roughness",
               "Transmission Weight", "Subsurface Weight", "Anisotropic", "Sheen Weight", "IOR"}
DATA_NODES = {"NORMAL_MAP", "BUMP", "DISPLACEMENT", "VECTOR_DISPLACEMENT"}


def r(v, n=4):
    if isinstance(v, float):
        return round(v, n)
    return [round(x, n) for x in v]


def objects(names=None, types=("MESH",)):
    if names:
        missing = [n for n in names if n not in bpy.data.objects]
        if missing:
            raise KeyError(f"objects not found: {missing}")
        return [bpy.data.objects[n] for n in names]
    pool = [o for o in bpy.context.scene.objects if not types or o.type in types]
    sel = [o for o in pool if o.select_get()]
    return sel or [o for o in pool if o.visible_get()]


def _feeds(sock, depth=4):
    out = set()
    for lk in sock.links:
        n = lk.to_node
        out.add((n.type, lk.to_socket.name))
        if depth and n.type not in DATA_NODES and n.type != "BSDF_PRINCIPLED":
            for o in n.outputs:
                out |= _feeds(o, depth - 1)
    return out


def _material_issues(ob):
    me, slots, out = ob.data, ob.material_slots, []
    idx = [0] * len(me.polygons)
    me.polygons.foreach_get("material_index", idx)
    used = set(idx)
    bad = sorted(i for i in used if i >= len(slots) or slots[i].material is None)
    if bad or not slots:
        out.append({"err": True, "msg": f"{ob.name}: faces use empty/missing material slot(s) {bad or [0]} (grey in engines)"})
    unused = [s.name or str(i) for i, s in enumerate(slots) if i not in used]
    if unused:
        out.append({"err": False, "msg": f"{ob.name}: unused material slot(s) {unused} (extra draw calls in some exporters)"})
    for i in sorted(used):
        mat = slots[i].material if i < len(slots) else None
        if mat is None or not mat.node_tree:
            continue
        for n in mat.node_tree.nodes:
            if n.type != "TEX_IMAGE":
                continue
            img = n.image
            if img is None:
                if n.outputs["Color"].is_linked or n.outputs["Alpha"].is_linked:
                    out.append({"err": False, "msg": f"{mat.name}: image node {n.name!r} has no image"})
                continue
            if img.source == "FILE" and not img.packed_file and not os.path.exists(bpy.path.abspath(img.filepath)):
                out.append({"err": True, "msg": f"{mat.name}: missing texture file {img.filepath!r}"})
            reach = _feeds(n.outputs["Color"])
            data_use = sorted({s for t, s in reach if t == "BSDF_PRINCIPLED" and s in DATA_INPUTS}
                              | {t.lower() for t, _s in reach if t in DATA_NODES})
            if data_use and not img.colorspace_settings.is_data:
                out.append({"err": True, "msg": f"{mat.name}: {img.name} feeds {data_use} but is {img.colorspace_settings.name} "
                                                "(must be Non-Color)"})
            if img.colorspace_settings.is_data and ("BSDF_PRINCIPLED", "Base Color") in reach:
                out.append({"err": False, "msg": f"{mat.name}: {img.name} is Non-Color but drives Base Color (looks washed out)"})
    return out


def _mesh_world(ob, use_mods):
    bm = bmesh.new()
    if use_mods:
        dg = bpy.context.evaluated_depsgraph_get()
        bm.from_object(ob, dg)
    else:
        bm.from_mesh(ob.data)
    bm.transform(ob.matrix_world)
    bm.verts.ensure_lookup_table()
    bm.faces.ensure_lookup_table()
    return bm


def _islands(bm):
    parent = list(range(len(bm.verts)))

    def find(i):
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i
    for e in bm.edges:
        a, b = find(e.verts[0].index), find(e.verts[1].index)
        if a != b:
            parent[a] = b
    roots = [find(i) for i in range(len(bm.verts))]
    remap = {r_: n for n, r_ in enumerate(dict.fromkeys(roots))}
    return [remap[r_] for r_ in roots]


def _point_in_tri(p, a, b, c, n):
    for u, v in ((a, b), (b, c), (c, a)):
        if (v - u).cross(p - u).dot(n) < -1e-9:
            return False
    return True


def _uv_stats(ob, bm_local):
    me = ob.data
    if not me.uv_layers:
        return {"uv_maps": 0}
    uv = bm_local.loops.layers.uv.active
    oob = total = zero = 0
    n = 128
    owner = np.full((n, n), -1, dtype=np.int64)
    over = np.zeros((n, n), dtype=bool)
    step = max(1, len(bm_local.faces) // 30000)
    for f in list(bm_local.faces)[::step]:
        pts = [l[uv].uv.copy() for l in f.loops]
        for p in pts:
            total += 1
            if p.x < -1e-4 or p.y < -1e-4 or p.x > 1.0001 or p.y > 1.0001:
                oob += 1
        a2 = sum(pts[i].x * pts[(i + 1) % len(pts)].y - pts[(i + 1) % len(pts)].x * pts[i].y
                 for i in range(len(pts)))
        if abs(a2) < 1e-12:
            zero += 1
            continue
        xs, ys = [p.x for p in pts], [p.y for p in pts]
        x0, x1 = max(0, int(min(xs) * n)), min(n, int(max(xs) * n) + 1)
        y0, y1 = max(0, int(min(ys) * n)), min(n, int(max(ys) * n) + 1)
        if x0 >= x1 or y0 >= y1:
            continue
        cx, cy = np.meshgrid((np.arange(x0, x1) + .5) / n, (np.arange(y0, y1) + .5) / n, indexing="ij")
        inside = np.zeros(cx.shape, dtype=bool)
        for i in range(1, len(pts) - 1):
            t = (pts[0], pts[i], pts[i + 1])
            d = [(t[(k + 1) % 3].x - t[k].x) * (cy - t[k].y) - (t[(k + 1) % 3].y - t[k].y) * (cx - t[k].x)
                 for k in range(3)]
            inside |= ((d[0] >= 0) & (d[1] >= 0) & (d[2] >= 0)) | ((d[0] <= 0) & (d[1] <= 0) & (d[2] <= 0))
        win, ov = owner[x0:x1, y0:y1], over[x0:x1, y0:y1]
        ov |= inside & (win >= 0) & (win != f.index)
        win[inside & (win < 0)] = f.index
    used = int((owner >= 0).sum())
    overlap = int(over.sum())
    return {"uv_maps": len(me.uv_layers), "uv_oob_pct": round(100 * oob / max(total, 1), 2),
            "uv_zero_area_faces": zero, "uv_overlap_pct": round(100 * overlap / max(used, 1), 2),
            "uv_coverage_pct": round(100 * used / n / n, 1)}


def measure(objects_=None, eps=0.001, tol=0.002, no_modifiers=False, max_tris=300000, uv=True):
    object_mode()
    obs = [o for o in objects(objects_) if o.type == "MESH"]
    if not obs:
        raise ValueError("no mesh objects to check")
    per = {}
    verts, tris, tri_meta = [], [], []
    island_info = {}
    gid_base = 0
    min_z = math.inf
    for oi, ob in enumerate(obs):
        bm = _mesh_world(ob, not no_modifiers)
        m = {}
        isl = _islands(bm)
        n_isl = max(isl) + 1 if isl else 0
        base_v = len(verts)
        verts.extend(v.co.copy() for v in bm.verts)
        if bm.verts:
            min_z = min(min_z, min(v.co.z for v in bm.verts))
        ecount = Counter(len(e.link_faces) for e in bm.edges)
        m["verts"], m["faces"] = len(bm.verts), len(bm.faces)
        m["tris"] = sum(len(f.verts) - 2 for f in bm.faces)
        m["ngons"] = sum(1 for f in bm.faces if len(f.verts) > 4)
        m["boundary_edges"] = ecount.get(1, 0)
        m["nonmanifold_edges"] = sum(c for k, c in ecount.items() if k > 2)
        m["wire_edges"] = ecount.get(0, 0)
        m["loose_verts"] = sum(1 for v in bm.verts if not v.link_edges)
        m["degenerate_faces"] = sum(1 for f in bm.faces if f.calc_area() < 1e-10)
        m["zero_length_edges"] = sum(1 for e in bm.edges if e.calc_length() < 1e-7)
        directed = Counter((l.vert.index, l.link_loop_next.vert.index) for f in bm.faces for l in f.loops)
        m["inconsistent_normals_edges"] = sum(1 for k, c in directed.items() if c > 1)
        kd = KDTree(len(bm.verts))
        for v in bm.verts:
            kd.insert(v.co, v.index)
        kd.balance()
        m["duplicate_verts"] = sum(1 for v in bm.verts if len(kd.find_range(v.co, 1e-5)) > 1) // 2
        m["islands"] = n_isl
        vol, closed = defaultdict(float), defaultdict(lambda: True)
        for e in bm.edges:
            if len(e.link_faces) != 2:
                closed[isl[e.verts[0].index]] = False
        bm_t = bm.copy()
        bmesh.ops.triangulate(bm_t, faces=bm_t.faces[:])
        bm_t.verts.ensure_lookup_table()
        ref = {}
        for v in bm.verts:
            ref.setdefault(isl[v.index], v.co.copy())
        for f in bm_t.faces:
            g = isl[f.verts[0].index]
            o = ref[g]
            a, b, c = (v.co - o for v in f.verts)
            vol[g] += a.dot(b.cross(c)) / 6.0
            tris.append(tuple(base_v + v.index for v in f.verts))
            tri_meta.append((oi, gid_base + g, f.normal.copy()))
        bm_t.free()
        m["inside_out_islands"] = sum(1 for g in range(n_isl) if closed[g] and vol[g] < -1e-9)
        groups = defaultdict(list)
        for i, g in enumerate(isl):
            groups[g].append(i)
        for g, idx in groups.items():
            pts = [bm.verts[i].co for i in idx]
            lo = Vector((min(p.x for p in pts), min(p.y for p in pts), min(p.z for p in pts)))
            hi = Vector((max(p.x for p in pts), max(p.y for p in pts), max(p.z for p in pts)))
            island_info[gid_base + g] = {"ob": ob.name, "verts": [base_v + i for i in idx],
                                         "center": (lo + hi) / 2, "size": (hi - lo).length,
                                         "closed": closed[g], "tris": []}
        gid_base += n_isl
        s = ob.scale
        m["scale"] = r(tuple(s), 3)
        m["scale_raw"] = [float(s.x), float(s.y), float(s.z)]
        m["neg_scale"] = bool(s.x * s.y * s.z < 0)
        m["materials"] = len(ob.material_slots)
        m["material_issues"] = _material_issues(ob)
        arm_mod = next((md for md in ob.modifiers if md.type == "ARMATURE" and md.object), None)
        if arm_mod and ob.vertex_groups:
            deform = {b.name for b in arm_mod.object.data.bones if b.use_deform}
            gidx = {g.index for g in ob.vertex_groups if g.name in deform}
            unweighted = over4 = 0
            for v in ob.data.vertices:
                ws = [g for g in v.groups if g.group in gidx and g.weight > 1e-4]
                unweighted += not ws
                over4 += len(ws) > 4
            m["unweighted_verts"], m["verts_over_4_influences"] = unweighted, over4
        if uv:
            bm_l = bmesh.new()
            bm_l.from_mesh(ob.data)
            m.update(_uv_stats(ob, bm_l))
            bm_l.free()
        bm.free()
        per[ob.name] = m

    ground = None if min_z == math.inf else min_z
    base = {"ok": True, "objects": per, "min_z": ground, "tri_count": len(tris), "geometry_skipped": False,
            "zf_labels": [], "contact_labels": [], "floating": [], "enclosed": []}
    if len(tris) > max_tris:
        base["geometry_skipped"] = True
        return base

    bvh = BVHTree.FromPolygons(verts, tris, epsilon=0.0)
    tri_sets = [set(t) for t in tris]
    for ti, (_, g, _) in enumerate(tri_meta):
        island_info[g]["tris"].append(ti)

    zf_pairs, contact_pairs = set(), set()
    for ti, t in enumerate(tris):
        a, b, c = (verts[i] for i in t)
        n = tri_meta[ti][2]
        if n.length < 0.5:
            continue
        cen = (a + b + c) / 3
        for p in (cen, cen.lerp(a, .6), cen.lerp(b, .6), cen.lerp(c, .6)):
            for _, _, tj, _ in bvh.find_nearest_range(p, eps):
                if tj is None or tj == ti:
                    continue
                if tri_sets[ti] & tri_sets[tj]:
                    continue
                n2 = tri_meta[tj][2]
                d = n.dot(n2)
                if abs(d) < 0.999:
                    continue
                a2, b2, c2 = (verts[i] for i in tris[tj])
                q = p - n2 * n2.dot(p - a2)
                if _point_in_tri(q, a2, b2, c2, n2):
                    (zf_pairs if d > 0 else contact_pairs).add((min(ti, tj), max(ti, tj)))

    def _label(i, j):
        oa, ob_ = obs[tri_meta[i][0]].name, obs[tri_meta[j][0]].name
        return f"{oa}<->{ob_}" if oa != ob_ else oa
    base["zf_labels"] = [_label(i, j) for i, j in sorted(zf_pairs)]
    base["contact_labels"] = [_label(i, j) for i, j in sorted(contact_pairs)]

    floating, enclosed = [], []
    if len(island_info) > 1:
        tri_island = [m_[1] for m_ in tri_meta]
        biggest = max(island_info, key=lambda g: island_info[g]["size"])
        for g, info in island_info.items():
            if g == biggest:
                continue
            touching = False
            vs = info["verts"]
            step = max(1, len(vs) // 400)
            for vi in vs[::step]:
                for _, _, tj, _ in bvh.find_nearest_range(verts[vi], tol):
                    if tj is not None and tri_island[tj] != g:
                        touching = True
                        break
                if touching:
                    break
            if not touching and info["tris"]:
                sub = BVHTree.FromPolygons(verts, [tris[t] for t in info["tris"]], epsilon=0.0)
                touching = any(tri_island[j] != g for _, j in sub.overlap(bvh))
            if touching:
                continue
            org, hits, d = info["center"], 0, Vector((0.137, 0.271, 0.953)).normalized()
            p = org.copy()
            for _ in range(64):
                loc, _, tj, _ = bvh.ray_cast(p, d)
                if loc is None:
                    break
                if tri_island[tj] != g:
                    hits += 1
                p = loc + d * 1e-5
            rec = {"object": info["ob"], "island_verts": len(vs), "center": r(tuple(info["center"]), 3)}
            (enclosed if hits % 2 == 1 else floating).append(rec)
    base["floating"], base["enclosed"] = floating, enclosed
    return base


emit(measure(objects_=A.get("objects") or None, eps=A["eps"], tol=A["tol"], no_modifiers=A["no_modifiers"],
             max_tris=A["max_tris"], uv=A["uv"]))
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args(profile: &str) -> QaArgs {
        QaArgs {
            objects: vec![],
            profile: profile.into(),
            eps: 0.001,
            tol: 0.002,
            no_modifiers: false,
            max_tris: 300000,
            uv: true,
        }
    }

    #[test]
    fn game_profile_fails_on_floating_part_and_warns_on_ngons() {
        let facts = json!({
            "objects": {"Chair": {"ngons": 2, "tris": 10, "scale_raw": [1.0, 1.0, 1.0], "scale": [1.0, 1.0, 1.0],
                                  "neg_scale": false, "material_issues": [], "uv_maps": 1, "uv_zero_area_faces": 0,
                                  "uv_oob_pct": 0.0, "uv_overlap_pct": 0.0}},
            "min_z": 0.0, "tri_count": 10, "geometry_skipped": false, "zf_labels": [], "contact_labels": [],
            "floating": [{"object": "Chair", "island_verts": 4, "center": [1.0, 2.0, 3.0]}], "enclosed": []
        });
        let out = assemble(&facts, &args("game"));
        assert_eq!(out["pass"], false);
        assert_eq!(
            out["errors"][0],
            "floating/detached part in Chair (4 verts at [1.0, 2.0, 3.0])"
        );
        assert_eq!(out["warnings"][0], "Chair: 2 n-gons");
    }

    #[test]
    fn enclosed_warning_lists_names_with_python_repr_quoting() -> Result<()> {
        let facts = json!({
            "objects": {"O'Brien": {"tris": 10, "scale_raw": [1.0, 1.0, 1.0], "scale": [1.0, 1.0, 1.0],
                                "neg_scale": false, "material_issues": [], "uv_maps": 1, "uv_zero_area_faces": 0,
                                "uv_oob_pct": 0.0, "uv_overlap_pct": 0.0}},
            "min_z": 0.0, "tri_count": 10, "geometry_skipped": false, "zf_labels": [], "contact_labels": [],
            "floating": [], "enclosed": [{"object": "O'Brien"}]
        });
        let out = assemble(&facts, &args("game"));
        let warning = out["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|w| w.as_str().filter(|s| s.contains("enclosed")))
            .ok_or_else(|| anyhow::anyhow!("no enclosed warning"))?;
        assert_eq!(
            warning,
            "1 parts fully enclosed, not touching (eyes/internals?): [\"O'Brien\"]"
        );
        Ok(())
    }

    #[test]
    fn py_list_f64_uses_python_float_repr() {
        let v = json!([1.0, 1e-5, 0.0001, 1e16, -2.5e-7, 123456.5]);
        assert_eq!(
            py_list_f64(&v),
            "[1.0, 1e-05, 0.0001, 1e+16, -2.5e-07, 123456.5]"
        );
    }

    #[test]
    fn render_profile_downgrades_floating_only_where_table_says() {
        let mut j = Judge::new("render");
        j.flag("nm", "non-manifold".into());
        j.flag("fl", "floating".into());
        assert!(j.warnings.is_empty());
        assert_eq!(j.errors, vec!["floating".to_string()]);
    }

    #[test]
    fn roblox_limits_tris_and_checks_uv_bounds() {
        let facts = json!({
            "objects": {"Big": {"tris": 25000, "scale_raw": [1.0, 1.0, 1.0], "scale": [1.0, 1.0, 1.0],
                                "neg_scale": false, "material_issues": [], "uv_maps": 1, "uv_zero_area_faces": 0,
                                "uv_oob_pct": 3.5, "uv_overlap_pct": 0.0}},
            "min_z": 0.0, "tri_count": 25000, "geometry_skipped": true, "zf_labels": [], "contact_labels": [],
            "floating": [], "enclosed": []
        });
        let out = assemble(&facts, &args("roblox"));
        let errs: Vec<&str> = out["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert!(errs.contains(&"Big: 25000 tris > roblox limit 20000"));
        assert!(errs.contains(&"Big: 3.5% UVs outside 0-1"));
        assert!(out["warnings"].as_array().is_some_and(|w| {
            w.iter()
                .any(|x| x.as_str().is_some_and(|s| s.contains("checks skipped")))
        }));
    }

    #[test]
    fn describe_pairs_counts_and_orders_most_frequent_first() {
        let labels: Vec<String> = ["A", "B<->C", "B<->C", "B<->C", "A"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let v = describe_pairs(&labels);
        assert_eq!(v, vec![("B<->C".to_string(), 3), ("A".to_string(), 2)]);
    }

    #[test]
    fn ground_warning_uses_tolerance() {
        let facts = json!({"objects": {}, "min_z": 0.05, "tri_count": 0, "geometry_skipped": false,
                           "zf_labels": [], "contact_labels": [], "floating": [], "enclosed": []});
        let out = assemble(&facts, &args("game"));
        assert!(
            out["warnings"][0]
                .as_str()
                .is_some_and(|s| s.starts_with("asset lowest point z=0.05"))
        );
    }

    #[test]
    fn validate_rejects_negative_tolerance() {
        let mut a = args("game");
        a.tol = -1.0;
        assert!(a.validate().is_err());
    }
}
