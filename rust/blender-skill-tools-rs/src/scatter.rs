//! `scatter`: biome scatter with Geometry Nodes. Poisson-disk instances of a source collection on a
//! target surface, kept where the interpolated normal is within a max slope and the height lies in a
//! band, with an optional density mask, random yaw/scale and partial normal alignment. One modifier
//! per layer; instances stay instances unless `--realize`. Rust owns the arguments, validation, the
//! default layer name and the empty-result warning; Blender builds the node tree and measures the
//! instances it produced.
//!
//! Residual: the node-group construction, layer collection exclusion, instance verification against
//! the surface, and the point export (`BODY`) are Blender-side Python.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::bpy;
use crate::runner::run_program;

pub const EMPTY_WARNING: &str =
    "no instances: density too low, or slope/height/mask filters exclude everything";

#[derive(Debug, Clone, Args)]
pub struct ScatterArgs {
    /// Surface object that receives the instances (heights are in its object space).
    #[arg(long)]
    pub target: String,
    /// Source collection; its objects are instanced and excluded from the view layer.
    #[arg(long)]
    pub collection: String,
    /// Maximum density per m² (Poisson disk).
    #[arg(long, default_value_t = 0.1)]
    pub density: f64,
    /// Minimum distance between instances (m).
    #[arg(long, default_value_t = 1.0)]
    pub min_distance: f64,
    /// Maximum surface slope (degrees from up).
    #[arg(long, default_value_t = 30.0)]
    pub max_slope: f64,
    /// Lowest instance height (m, target object space).
    #[arg(long, default_value_t = -1e9, allow_hyphen_values = true)]
    pub height_min: f64,
    /// Highest instance height (m, target object space).
    #[arg(long, default_value_t = 1e9, allow_hyphen_values = true)]
    pub height_max: f64,
    /// Vertex group or float attribute used as the density factor.
    #[arg(long)]
    pub mask: Option<String>,
    /// Random scale range: MIN MAX.
    #[arg(long, num_args = 2, value_names = ["MIN", "MAX"], default_values_t = [0.8, 1.2])]
    pub scale: Vec<f64>,
    /// Surface normal alignment: 0 = upright (trees), 1 = fully aligned (rocks).
    #[arg(long, default_value_t = 0.0)]
    pub align: f64,
    /// Random seed.
    #[arg(long, default_value_t = 0)]
    pub seed: i64,
    /// Realize instances as mesh (only when an exporter or boolean needs real geometry).
    #[arg(long)]
    pub realize: bool,
    /// Modifier name (default: ENV_<collection>).
    #[arg(long)]
    pub name: Option<String>,
    /// Write instance world transforms (Z-up, metres) as JSON for engine foliage or instancing tools.
    #[arg(long)]
    pub export_points: Option<String>,
    /// Save the .blend here after scattering (default: not saved).
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl ScatterArgs {
    pub fn validate(&self) -> Result<()> {
        if self.target.is_empty() {
            bail!("--target must not be empty");
        }
        if self.collection.is_empty() {
            bail!("--collection must not be empty");
        }
        if self.density < 0.0 {
            bail!("--density must be non-negative");
        }
        if self.min_distance < 0.0 {
            bail!("--min-distance must be non-negative");
        }
        if !(0.0..=180.0).contains(&self.max_slope) {
            bail!("--max-slope must be between 0 and 180 degrees");
        }
        if self.height_min > self.height_max {
            bail!("--height-min must not exceed --height-max");
        }
        match self.scale.as_slice() {
            [lo, hi] if *lo > 0.0 && lo <= hi => {}
            _ => bail!("--scale MIN MAX must be positive with MIN <= MAX"),
        }
        if !(0.0..=1.0).contains(&self.align) {
            bail!("--align must be between 0 and 1");
        }
        if self.name.as_deref() == Some("") {
            bail!("--name must not be empty");
        }
        Ok(())
    }

    fn layer_name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("ENV_{}", self.collection))
    }

    fn program_args(&self, blend: Option<&Path>) -> Result<Value> {
        let abs = |p: &str| -> Result<Value> {
            Ok(Value::String(bpy::abspath(p, blend)?.display().to_string()))
        };
        Ok(json!({
            "target": self.target,
            "collection": self.collection,
            "density": self.density,
            "min_distance": self.min_distance,
            "max_slope": self.max_slope,
            "height_min": self.height_min,
            "height_max": self.height_max,
            "mask": self.mask,
            "scale": self.scale,
            "align": self.align,
            "seed": self.seed,
            "realize": self.realize,
            "name": self.layer_name(),
            "export_points": match &self.export_points {
                Some(p) => abs(p)?,
                None => Value::Null,
            },
            "save": match &self.save {
                Some(p) => abs(&p.display().to_string())?,
                None => Value::Null,
            },
        }))
    }
}

/// Warning when a non-realized scatter placed nothing; `None` otherwise.
pub fn empty_warning(realize: bool, instances: Option<u64>) -> Option<&'static str> {
    (!realize && instances == Some(0)).then_some(EMPTY_WARNING)
}

pub fn run(
    exe: &Path,
    blend: Option<&Path>,
    user_prefs: bool,
    args: &ScatterArgs,
) -> Result<Value> {
    args.validate()?;
    let program = bpy::program(&args.program_args(blend)?, BODY);
    let mut report = run_program(exe, blend, user_prefs, &program)?;
    let instances = report.get("instances").and_then(Value::as_u64);
    if let Some(w) = empty_warning(args.realize, instances) {
        report["warning"] = Value::String(w.to_string());
    }
    Ok(report)
}

/// Blender-side program: node-group build, layer setup, instance verification and exports.
/// Mirrors the original scatter.py node logic.
const BODY: &str = r##"
import math
import os
from mathutils import geometry

TREE = "ENV_Scatter"


def _on(socks, name):
    """Enabled socket by name: Random Value keeps one hidden Min/Max/Value per data type (5.2 renamed ids)."""
    return next(s for s in socks if s.enabled and s.name == name)


def build_tree():
    ng = bpy.data.node_groups.get(TREE)
    if ng is not None:
        return ng
    ng = bpy.data.node_groups.new(TREE, "GeometryNodeTree")
    ng.is_modifier = True
    for nm, kind, d in (("Geometry", "Geometry", None), ("Collection", "Collection", None),
                        ("Density", "Float", 0.1), ("Distance Min", "Float", 1.0), ("Max Slope", "Float", 30.0),
                        ("Height Min", "Float", -1e9), ("Height Max", "Float", 1e9), ("Mask", "Float", 1.0),
                        ("Scale Min", "Float", 0.8), ("Scale Max", "Float", 1.2), ("Align", "Float", 0.0),
                        ("Seed", "Int", 0), ("Realize", "Bool", False)):
        s = ng.interface.new_socket(nm, in_out="INPUT", socket_type=f"NodeSocket{kind}")
        if d is not None:
            s.default_value = d
    ng.interface.new_socket("Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
    L = ng.links.new

    def N(type_, **props):
        node = ng.nodes.new(type_)
        for k, v in props.items():
            setattr(node, k, v)
        return node
    gi, go = N("NodeGroupInput"), N("NodeGroupOutput")
    I = gi.outputs
    dist = N("GeometryNodeDistributePointsOnFaces", distribute_method="POISSON")
    L(I["Geometry"], dist.inputs["Mesh"])
    L(I["Density"], dist.inputs["Density Max"])
    L(I["Distance Min"], dist.inputs["Distance Min"])
    L(I["Mask"], dist.inputs["Density Factor"])
    L(I["Seed"], dist.inputs["Seed"])
    # keep points whose surface normal is within Max Slope of up and whose height is inside the band
    sep_n = N("ShaderNodeSeparateXYZ")
    L(dist.outputs["Normal"], sep_n.inputs[0])
    cosmax = N("ShaderNodeMath", operation="COSINE")
    rad = N("ShaderNodeMath", operation="RADIANS")
    L(I["Max Slope"], rad.inputs[0])
    L(rad.outputs[0], cosmax.inputs[0])
    flat = N("FunctionNodeCompare", data_type="FLOAT", operation="GREATER_EQUAL")
    L(sep_n.outputs["Z"], _on(flat.inputs, "A"))
    L(cosmax.outputs[0], _on(flat.inputs, "B"))
    sep_p = N("ShaderNodeSeparateXYZ")
    L(N("GeometryNodeInputPosition").outputs[0], sep_p.inputs[0])
    above = N("FunctionNodeCompare", data_type="FLOAT", operation="GREATER_EQUAL")
    L(sep_p.outputs["Z"], _on(above.inputs, "A"))
    L(I["Height Min"], _on(above.inputs, "B"))
    below = N("FunctionNodeCompare", data_type="FLOAT", operation="LESS_EQUAL")
    L(sep_p.outputs["Z"], _on(below.inputs, "A"))
    L(I["Height Max"], _on(below.inputs, "B"))
    a1 = N("FunctionNodeBooleanMath", operation="AND")
    L(flat.outputs[0], a1.inputs[0])
    L(above.outputs[0], a1.inputs[1])
    keep = N("FunctionNodeBooleanMath", operation="AND")
    L(a1.outputs[0], keep.inputs[0])
    L(below.outputs[0], keep.inputs[1])
    # rotation: lean Z toward the surface normal by Align, then a random yaw about the local Z
    yaw = N("FunctionNodeRandomValue", data_type="FLOAT")
    _on(yaw.inputs, "Max").default_value = 2 * math.pi
    L(I["Seed"], _on(yaw.inputs, "Seed"))
    eul = N("ShaderNodeCombineXYZ")
    L(_on(yaw.outputs, "Value"), eul.inputs["Z"])
    e2r = N("FunctionNodeEulerToRotation")
    L(eul.outputs[0], e2r.inputs[0])
    align = N("FunctionNodeAlignRotationToVector")
    align.axis = "Z"
    L(I["Align"], align.inputs["Factor"])
    L(dist.outputs["Normal"], align.inputs["Vector"])
    rot = N("FunctionNodeRotateRotation")
    rot.rotation_space = "LOCAL"
    L(align.outputs[0], rot.inputs["Rotation"])
    L(e2r.outputs[0], rot.inputs["Rotate By"])
    scl = N("FunctionNodeRandomValue", data_type="FLOAT")
    L(I["Scale Min"], _on(scl.inputs, "Min"))
    L(I["Scale Max"], _on(scl.inputs, "Max"))
    sd = N("ShaderNodeMath", operation="ADD")
    L(I["Seed"], sd.inputs[0])
    sd.inputs[1].default_value = 7
    L(sd.outputs[0], _on(scl.inputs, "Seed"))
    col = N("GeometryNodeCollectionInfo")
    col.transform_space = "ORIGINAL"
    L(I["Collection"], col.inputs["Collection"])
    col.inputs["Separate Children"].default_value = True
    col.inputs["Reset Children"].default_value = True  # each child instanced at its own origin
    inst = N("GeometryNodeInstanceOnPoints")
    L(dist.outputs["Points"], inst.inputs["Points"])
    L(keep.outputs[0], inst.inputs["Selection"])
    L(col.outputs[0], inst.inputs["Instance"])
    inst.inputs["Pick Instance"].default_value = True
    pick = N("FunctionNodeRandomValue", data_type="INT")
    _on(pick.inputs, "Min").default_value, _on(pick.inputs, "Max").default_value = 0, 1 << 20
    L(I["Seed"], _on(pick.inputs, "Seed"))
    L(_on(pick.outputs, "Value"), inst.inputs["Instance Index"])
    L(rot.outputs[0], inst.inputs["Rotation"])
    L(_on(scl.outputs, "Value"), inst.inputs["Scale"])
    real = N("GeometryNodeRealizeInstances")
    L(inst.outputs[0], real.inputs["Geometry"])
    sw = N("GeometryNodeSwitch", input_type="GEOMETRY")
    L(I["Realize"], sw.inputs["Switch"])
    L(inst.outputs[0], sw.inputs["False"])
    L(real.outputs[0], sw.inputs["True"])
    join = N("GeometryNodeJoinGeometry")
    L(sw.outputs[0], join.inputs[0])
    L(I["Geometry"], join.inputs[0])
    L(join.outputs[0], go.inputs[0])
    return ng


def _instances(target):
    dg = bpy.context.evaluated_depsgraph_get()
    return [(i.matrix_world.copy(), i.object.original.name) for i in dg.object_instances
            if i.is_instance and i.parent and i.parent.original == target]


def _layer_coll(lc, name):
    if lc.collection.name == name:
        return lc
    for ch in lc.children:
        f = _layer_coll(ch, name)
        if f is not None:
            return f
    return None


object_mode()
tgt, coll = bpy.data.objects[A["target"]], bpy.data.collections[A["collection"]]
if not coll.all_objects:
    raise ValueError(f"collection {A['collection']!r} is empty")
name = A["name"]
ng = build_tree()
md = tgt.modifiers.get(name) or tgt.modifiers.new(name, "NODES")
md.node_group = ng
ids = {i.name: i.identifier for i in ng.interface.items_tree if getattr(i, "in_out", "") == "INPUT"}
ins = md.properties.inputs
smin, smax = A["scale"]
for k, v in (("Collection", coll), ("Density", A["density"]), ("Distance Min", A["min_distance"]),
             ("Max Slope", A["max_slope"]), ("Height Min", A["height_min"]), ("Height Max", A["height_max"]),
             ("Scale Min", smin), ("Scale Max", smax), ("Align", A["align"]), ("Seed", A["seed"]),
             ("Realize", A["realize"])):
    getattr(ins, ids[k]).value = v
m = getattr(ins, ids["Mask"])
if A["mask"]:
    m.type, m.attribute_name = "ATTRIBUTE", A["mask"]
else:
    m.type, m.value = "VALUE", 1.0
lc = _layer_coll(bpy.context.view_layer.layer_collection, coll.name)  # the source shouldn't render at the origin
if lc is not None:
    lc.exclude = True
res = {"ok": True, "target": A["target"], "modifier": name, "collection": A["collection"]}
if A["realize"]:
    me = tgt.evaluated_get(bpy.context.evaluated_depsgraph_get()).to_mesh()
    res["tris_total"] = sum(len(p.vertices) - 2 for p in me.polygons)
    tgt.evaluated_get(bpy.context.evaluated_depsgraph_get()).to_mesh_clear()
else:
    inst = _instances(tgt)
    res["instances"] = len(inst)
    res["by_source"] = {}
    for _m, src in inst:
        res["by_source"][src] = res["by_source"].get(src, 0) + 1
    if inst:  # verify the filters on the surface under each instance, with GN's interpolated normal
        surf = tgt.evaluated_get(bpy.context.evaluated_depsgraph_get())  # instances aren't in its mesh
        me = surf.to_mesh()
        me.calc_loop_triangles()
        cn = me.corner_normals
        by_poly = {}
        for t in me.loop_triangles:
            by_poly.setdefault(t.polygon_index, []).append(t)
        tinv = tgt.matrix_world.inverted()
        worst, zs = 0.0, []
        for mw, _src in inst[:: max(1, len(inst) // 500)]:
            p = tinv @ mw.translation
            ok, loc, _n, fi = surf.closest_point_on_mesh(p)
            if not ok:
                continue
            best = None
            for t in by_poly.get(fi, []):
                a, b, c = (me.vertices[v].co for v in t.vertices)
                w = geometry.barycentric_transform(loc, a, b, c, Vector((1, 0, 0)), Vector((0, 1, 0)), Vector((0, 0, 1)))
                if best is None or min(w) > min(best[1]):
                    best = (t, w)
            t, w = best
            n = sum((cn[li].vector * wi for li, wi in zip(t.loops, w)), Vector()).normalized()
            worst = max(worst, math.degrees(math.acos(max(-1.0, min(1.0, n.z)))))
            zs.append(p.z)
        surf.to_mesh_clear()
        res["slope_max_deg"] = round(worst, 2)
        res["height_range"] = [round(min(zs), 3), round(max(zs), 3)]
        area = sum(pl.area for pl in tgt.data.polygons) * abs(tgt.matrix_world.determinant()) ** (2 / 3)
        res["per_m2"] = round(len(inst) / max(area, 1e-9), 5)
    if A["export_points"] and inst:  # world transforms for engine foliage/instancing tools (Z-up, meters)
        path = A["export_points"]
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
        rows = []
        for mw, src in inst:
            loc, rot, scl = mw.decompose()
            rows.append({"source": src, "location": [round(v, 4) for v in loc],
                         "rotation_quat_wxyz": [round(v, 5) for v in rot], "scale": [round(v, 4) for v in scl]})
        with open(path, "w", encoding="utf-8") as f:
            json.dump({"up": "Z", "units": "m", "instances": rows}, f)
        res["points_file"] = path
if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    res["saved"] = A["save"]
emit(res)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> ScatterArgs {
        ScatterArgs {
            target: "Terrain".into(),
            collection: "Trees".into(),
            density: 0.02,
            min_distance: 5.0,
            max_slope: 25.0,
            height_min: -1e9,
            height_max: 45.0,
            mask: None,
            scale: vec![0.8, 1.2],
            align: 0.0,
            seed: 0,
            realize: false,
            name: None,
            export_points: None,
            save: None,
        }
    }

    #[test]
    fn rejects_inverted_height_band_and_bad_scale() {
        let mut a = args();
        a.height_min = 50.0;
        assert!(a.validate().is_err());
        let mut b = args();
        b.scale = vec![2.0, 1.0];
        assert!(b.validate().is_err());
        let mut c = args();
        c.density = -0.1;
        assert!(c.validate().is_err());
        assert!(args().validate().is_ok());
    }

    #[test]
    fn layer_defaults_to_collection_name_and_resolves_points_against_blend() -> Result<()> {
        let mut a = args();
        a.export_points = Some("//trees.json".into());
        let v = a.program_args(Some(Path::new("/proj/a.blend")))?;
        assert_eq!(v["name"], "ENV_Trees");
        assert_eq!(v["export_points"], "/proj/trees.json");
        assert!(v["mask"].is_null());
        let mut b = args();
        b.name = Some("ENV_Rocks".into());
        assert_eq!(b.program_args(None)?["name"], "ENV_Rocks");
        Ok(())
    }

    #[test]
    fn warns_only_when_a_placed_scatter_is_empty() {
        assert_eq!(empty_warning(false, Some(0)), Some(EMPTY_WARNING));
        assert_eq!(empty_warning(false, Some(3)), None);
        assert_eq!(empty_warning(true, None), None);
    }
}
