//! `garment`: game clothing from a body. Rust validates the request and judges body poke-through
//! from the ray samples Blender measures; Blender does the mesh, modifier and cloth work.

use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::PathBuf;

use crate::bpy;
use crate::round_to;
use crate::runner::run_program;

/// Penetration tolerance (m): a body vert this close in front of the garment counts as poking.
pub const POKE_TOL: f64 = 0.0005;

#[derive(Debug, Clone, clap::Args)]
pub struct GarmentArgs {
    /// Body object to dress.
    #[arg(long)]
    pub body: String,
    /// Body vertex group (verts weighted > 0.5) that defines the region.
    #[arg(long)]
    pub group: Option<String>,
    /// World-space Z band (lower bound), used with --zmax when no group is given.
    #[arg(long, allow_hyphen_values = true)]
    pub zmin: Option<f64>,
    /// World-space Z band (upper bound).
    #[arg(long, allow_hyphen_values = true)]
    pub zmax: Option<f64>,
    /// Garment object name.
    #[arg(long, default_value = "Garment")]
    pub name: String,
    /// Ease: gap to the skin (m).
    #[arg(long, default_value_t = 0.008)]
    pub offset: f64,
    /// Cloth thickness (m).
    #[arg(long, default_value_t = 0.003)]
    pub thickness: f64,
    /// Subdivision levels on the garment (0 = off).
    #[arg(long, default_value_t = 0)]
    pub subdiv: u32,
    /// Max bone influences per garment vertex.
    #[arg(long, default_value_t = 4)]
    pub max_influences: u32,
    /// Hide body faces covered by the garment (delete them on export for games).
    #[arg(long)]
    pub hide_body: bool,
    /// Cloth-sim frames to settle folds (0 = off).
    #[arg(long, default_value_t = 0)]
    pub drape: u32,
    /// Copy body shape keys as garment shape keys.
    #[arg(long)]
    pub morphs: bool,
    /// Measure an existing garment against --body instead of building one.
    #[arg(long)]
    pub check: Option<String>,
    /// Save the .blend after building.
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl GarmentArgs {
    /// Reject requests that cannot run before Blender is launched.
    pub fn validate(&self) -> Result<()> {
        if self.check.is_none()
            && self.group.is_none()
            && (self.zmin.is_none() || self.zmax.is_none())
        {
            bail!("give --group or both --zmin and --zmax");
        }
        if self.max_influences == 0 {
            bail!("--max-influences must be at least 1");
        }
        Ok(())
    }

    fn program_args(&self) -> Value {
        json!({
            "body": self.body, "group": self.group, "zmin": self.zmin, "zmax": self.zmax,
            "name": self.name, "offset": self.offset, "thickness": self.thickness,
            "subdiv": self.subdiv, "max_influences": self.max_influences, "hide_body": self.hide_body,
            "drape": self.drape, "morphs": self.morphs, "check": self.check,
            "save": self.save.as_ref().map(|p| p.display().to_string()),
        })
    }
}

/// One body vertex's ray results: distance to the garment's outer and inner surfaces (None = no hit).
pub type Sample = (Option<f64>, Option<f64>);

#[derive(Debug, Clone, PartialEq)]
pub struct Penetration {
    pub covered_verts: usize,
    pub poke_verts: usize,
    pub poke_max_m: f64,
}

/// Classify ray samples. A body vert is covered when either ray hits the garment; it pokes through
/// when the inner surface is hit first (body behind the cloth) or the outer surface is within `tol`.
pub fn classify(samples: &[Sample], tol: f64) -> Penetration {
    let mut covered = 0;
    let mut poke = 0;
    let mut worst = 0.0_f64;
    for &(d_o, d_i) in samples {
        if d_o.is_none() && d_i.is_none() {
            continue;
        }
        covered += 1;
        match (d_o, d_i) {
            (_, Some(di)) if d_o.is_none_or(|dof| di < dof) => {
                poke += 1;
                worst = worst.max(di);
            }
            (Some(dof), _) if dof < tol => poke += 1,
            _ => {}
        }
    }
    Penetration {
        covered_verts: covered,
        poke_verts: poke,
        poke_max_m: round_to(worst, 5),
    }
}

/// Parse the `samples` array Blender emits: `[[d_outer|null, d_inner|null], ...]`.
pub fn parse_samples(v: &Value) -> Result<Vec<Sample>> {
    let Some(rows) = v.as_array() else {
        bail!("samples must be an array")
    };
    rows.iter()
        .map(|row| {
            let pair = row.as_array().filter(|a| a.len() == 2);
            let Some(pair) = pair else {
                bail!("sample must be a [outer, inner] pair")
            };
            Ok((pair[0].as_f64(), pair[1].as_f64()))
        })
        .collect()
}

/// Build the result document from the facts Blender measured.
pub fn assemble(facts: &Value, args: &GarmentArgs) -> Result<Value> {
    let samples = parse_samples(&facts["samples"])?;
    let pen = classify(&samples, POKE_TOL);
    let garment = facts["garment"].as_str().unwrap_or(&args.name).to_string();
    let mut res = serde_json::Map::new();
    res.insert("ok".into(), json!(true));
    res.insert("garment".into(), json!(garment));
    res.insert("region_verts".into(), facts["region_verts"].clone());
    res.insert("offset_m".into(), json!(args.offset));
    res.insert("thickness_m".into(), json!(args.thickness));
    for key in [
        "vertex_groups",
        "draped_frames",
        "morphs",
        "armature",
        "hidden_group",
        "hidden_verts",
    ] {
        if let Some(v) = facts.get(key).filter(|v| !v.is_null()) {
            res.insert(key.into(), v.clone());
        }
    }
    res.insert("covered_verts".into(), json!(pen.covered_verts));
    res.insert("poke_verts".into(), json!(pen.poke_verts));
    res.insert("poke_max_m".into(), json!(pen.poke_max_m));
    if pen.poke_verts > 0 {
        res.insert(
            "warning".into(),
            json!("body pokes through: raise --offset, smooth the body there, or --hide-body"),
        );
    }
    Ok(Value::Object(res))
}

/// Result for `--check`: penetration only, no build warnings.
pub fn assemble_check(facts: &Value) -> Result<Value> {
    let samples = parse_samples(&facts["samples"])?;
    let pen = classify(&samples, POKE_TOL);
    Ok(json!({
        "ok": true,
        "garment": facts["garment"],
        "covered_verts": pen.covered_verts,
        "poke_verts": pen.poke_verts,
        "poke_max_m": pen.poke_max_m,
    }))
}

/// Run the garment program in Blender and judge its facts.
pub fn run(
    exe: &std::path::Path,
    blend: Option<&std::path::Path>,
    user_prefs: bool,
    args: &GarmentArgs,
) -> Result<Value> {
    args.validate()?;
    let program = bpy::program(&args.program_args(), BODY);
    let facts = run_program(exe, blend, user_prefs, &program)?;
    if args.check.is_some() {
        assemble_check(&facts)
    } else {
        assemble(&facts, args)
    }
}

/// Blender-side program body. Reads `A` (the arguments) and emits the measured facts as JSON.
const BODY: &str = r##"
object_mode()
bod = bpy.data.objects[A["body"]]

def penetration_samples(garment, body, reach=0.1):
    dg = bpy.context.evaluated_depsgraph_get()
    ge, be = garment.evaluated_get(dg), body.evaluated_get(dg)
    bme = be.to_mesh()
    try:
        ginv, bmw = garment.matrix_world.inverted(), body.matrix_world
        gdir, nmat = ginv.to_3x3(), bmw.to_3x3().inverted().transposed()
        out = []
        for v in bme.vertices:
            p = ginv @ (bmw @ v.co)
            n = (gdir @ (nmat @ v.normal)).normalized()
            hit_o, loc_o, _n, _i = ge.ray_cast(p, n, distance=reach)
            hit_i, loc_i, _n, _i = ge.ray_cast(p, -n, distance=reach)
            out.append([(loc_o - p).length if hit_o else None, (loc_i - p).length if hit_i else None])
        return out
    finally:
        be.to_mesh_clear()

def region(body, group, zmin, zmax):
    me = body.data
    if group:
        if group not in body.vertex_groups:
            raise KeyError("vertex group %r not on %s" % (group, body.name))
        gi = body.vertex_groups[group].index
        return {v.index for v in me.vertices if any(g.group == gi and g.weight > 0.5 for g in v.groups)}
    mw = body.matrix_world
    return {v.index for v in me.vertices if zmin <= (mw @ v.co).z <= zmax}

def shell(body, verts, name, offset):
    bm = bmesh.new()
    bm.from_mesh(body.data)
    bm.transform(body.matrix_world)
    bm.normal_update()
    drop = [f for f in bm.faces if not all(v.index in verts for v in f.verts)]
    bmesh.ops.delete(bm, geom=drop, context="FACES")
    for v in bm.verts:
        v.co += v.normal * offset
    me = bpy.data.meshes.new(name)
    bm.to_mesh(me)
    bm.free()
    ob = bpy.data.objects.get(name)
    if ob is None:
        ob = bpy.data.objects.new(name, me)
        bpy.context.scene.collection.objects.link(ob)
    else:
        ob.data = me
    ob.matrix_world.identity()
    return ob

def transfer_weights(garment, body, max_inf):
    for vg in body.vertex_groups:
        if vg.name not in garment.vertex_groups:
            garment.vertex_groups.new(name=vg.name)
    dt = garment.modifiers.new("Weights", "DATA_TRANSFER")
    dt.object, dt.use_object_transform = body, True
    dt.use_vert_data, dt.data_types_verts = True, {"VGROUP_WEIGHTS"}
    dt.vert_mapping = "POLYINTERP_NEAREST"
    dt.layers_vgroup_select_src, dt.layers_vgroup_select_dst = "ALL", "NAME"
    select_only([garment])
    with bpy.context.temp_override(object=garment, active_object=garment):
        bpy.ops.object.modifier_move_to_index(modifier=dt.name, index=0)
        bpy.ops.object.modifier_apply(modifier=dt.name)
        bpy.ops.object.vertex_group_limit_total(group_select_mode="ALL", limit=max_inf)
        bpy.ops.object.vertex_group_normalize_all(group_select_mode="ALL", lock_active=False)
        bpy.ops.object.vertex_group_clean(group_select_mode="ALL", limit=0.001)

def hide_body(body, verts, name, inset=1):
    me = body.data
    keep = set(verts)
    for _ in range(inset):
        border = {v for e in me.edges for v in e.vertices if (e.vertices[0] in keep) != (e.vertices[1] in keep)}
        keep -= border
    gname = "Hidden_" + name
    vg = body.vertex_groups.get(gname) or body.vertex_groups.new(name=gname)
    vg.remove(range(len(me.vertices)))
    vg.add(sorted(keep), 1.0, "REPLACE")
    md = body.modifiers.get(gname) or body.modifiers.new(gname, "MASK")
    md.vertex_group, md.invert_vertex_group = gname, True
    return gname, len(keep)

def drape(garment, body, frames, pin_frac=0.08):
    me = garment.data
    zs = [(garment.matrix_world @ v.co).z for v in me.vertices]
    top = max(zs) - (max(zs) - min(zs)) * pin_frac
    pin = garment.vertex_groups.get("Pin") or garment.vertex_groups.new(name="Pin")
    pin.add([i for i, z in enumerate(zs) if z >= top], 1.0, "REPLACE")
    cl = garment.modifiers.new("Drape", "CLOTH")
    s = cl.settings
    s.quality, s.mass, s.tension_stiffness, s.bending_stiffness = 8, 0.15, 15.0, 0.5
    s.vertex_group_mass = "Pin"
    cl.collision_settings.distance_min = 0.003
    cl.collision_settings.use_self_collision = False
    added = body.collision is None or not any(m.type == "COLLISION" for m in body.modifiers)
    if added:
        body.modifiers.new("Collision", "COLLISION")
    body.collision.thickness_outer = 0.003
    sc = bpy.context.scene
    cl.point_cache.frame_start, cl.point_cache.frame_end = sc.frame_current, sc.frame_current + frames
    f0 = sc.frame_current
    for f in range(f0, f0 + frames + 1):
        sc.frame_set(f)
    select_only([garment])
    with bpy.context.temp_override(object=garment, active_object=garment):
        bpy.ops.object.modifier_apply(modifier=cl.name)
    sc.frame_set(f0)
    if added:
        body.modifiers.remove(body.modifiers["Collision"])
    if "Pin" in garment.vertex_groups:
        garment.vertex_groups.remove(garment.vertex_groups["Pin"])

def transfer_morphs(garment, body):
    keys = body.data.shape_keys
    if keys is None or len(keys.key_blocks) < 2:
        return []
    arm = next((m.object for m in body.modifiers if m.type == "ARMATURE" and m.object), None)
    prev_pos = arm.data.pose_position if arm else None
    if arm:
        arm.data.pose_position = "REST"
    vals = {kb.name: kb.value for kb in keys.key_blocks}
    for kb in keys.key_blocks:
        kb.value = 0.0
    sd = garment.modifiers.new("FollowBody", "SURFACE_DEFORM")
    sd.target = body
    select_only([garment])
    done = []
    with bpy.context.temp_override(object=garment, active_object=garment):
        bpy.ops.object.modifier_move_to_index(modifier=sd.name, index=0)
        bpy.context.view_layer.update()
        bpy.ops.object.surfacedeform_bind(modifier=sd.name)
        if garment.data.shape_keys is None:
            garment.shape_key_add(name="Basis", from_mix=False)
        for kb in keys.key_blocks[1:]:
            kb.value = 1.0
            bpy.context.view_layer.update()
            bpy.ops.object.modifier_apply_as_shapekey(modifier=sd.name, keep_modifier=True)
            gk = garment.data.shape_keys.key_blocks[-1]
            gk.name, gk.value = kb.name, 0.0
            kb.value = 0.0
            done.append(kb.name)
        bpy.ops.object.modifier_remove(modifier=sd.name)
    for kb in keys.key_blocks:
        kb.value = vals[kb.name]
    if arm:
        arm.data.pose_position = prev_pos
    return done

if A.get("check"):
    emit({"garment": A["check"], "samples": penetration_samples(bpy.data.objects[A["check"]], bod)})
else:
    verts = region(bod, A.get("group"), A.get("zmin"), A.get("zmax"))
    if not verts:
        raise ValueError("region is empty")
    name = A["name"]
    g = shell(bod, verts, name, A["offset"])
    facts = {"garment": g.name, "region_verts": len(verts), "armature": None}
    arm = next((m.object for m in bod.modifiers if m.type == "ARMATURE" and m.object), None)
    if bod.vertex_groups:
        transfer_weights(g, bod, A["max_influences"])
        facts["vertex_groups"] = len(g.vertex_groups)
    if A["subdiv"]:
        sd = g.modifiers.new("Subdiv", "SUBSURF")
        sd.levels = sd.render_levels = A["subdiv"]
    if A["drape"]:
        drape(g, bod, int(A["drape"]))
        facts["draped_frames"] = int(A["drape"])
    if A["morphs"]:
        facts["morphs"] = transfer_morphs(g, bod)
    if A["thickness"] > 0:
        so = g.modifiers.new("Thickness", "SOLIDIFY")
        so.thickness, so.offset, so.use_even_offset, so.use_quality_normals = A["thickness"], 1.0, True, True
    if arm is not None:
        am = g.modifiers.new("Armature", "ARMATURE")
        am.object = arm
        g.parent = arm
        g.matrix_parent_inverse = arm.matrix_world.inverted()
        facts["armature"] = arm.name
    if A["hide_body"]:
        facts["hidden_group"], facts["hidden_verts"] = hide_body(bod, verts, name)
    bpy.context.view_layer.update()
    facts["samples"] = penetration_samples(g, bod)
    if A.get("save"):
        bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    emit(facts)
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inner_hit_first_is_poke_with_max_depth() {
        let s = [
            (Some(0.02), Some(0.004)),
            (Some(0.01), Some(0.02)),
            (None, None),
        ];
        let p = classify(&s, POKE_TOL);
        assert_eq!(
            p,
            Penetration {
                covered_verts: 2,
                poke_verts: 1,
                poke_max_m: 0.004
            }
        );
    }

    #[test]
    fn outer_hit_within_tolerance_pokes() {
        let p = classify(&[(Some(0.0002), None)], POKE_TOL);
        assert_eq!(p.poke_verts, 1);
        let q = classify(&[(Some(0.01), None)], POKE_TOL);
        assert_eq!(q.poke_verts, 0);
        assert_eq!(q.covered_verts, 1);
    }

    #[test]
    fn validate_requires_region_or_band() {
        let mut a = sample_args();
        a.group = None;
        assert!(a.validate().is_err());
        a.zmin = Some(1.0);
        a.zmax = Some(1.5);
        assert!(a.validate().is_ok());
    }

    #[test]
    fn assemble_warns_only_when_body_pokes() {
        let facts = json!({"garment": "Shirt", "region_verts": 10, "samples": [[0.0001, null]]});
        let out = assemble(&facts, &sample_args()).unwrap_or_default();
        assert_eq!(out["poke_verts"], 1);
        assert!(out.get("warning").is_some());
        let clean = json!({"garment": "Shirt", "region_verts": 10, "samples": [[0.02, null]]});
        let ok = assemble(&clean, &sample_args()).unwrap_or_default();
        assert!(ok.get("warning").is_none());
        assert_eq!(ok["covered_verts"], 1);
    }

    #[test]
    fn check_mode_reports_penetration_only() {
        let facts = json!({"garment": "Shirt", "samples": [[null, 0.002]]});
        let out = assemble_check(&facts).unwrap_or_default();
        assert_eq!(out["poke_max_m"], 0.002);
        assert!(out.get("warning").is_none());
    }

    #[test]
    fn program_args_carry_check_and_band() {
        let mut a = sample_args();
        a.zmin = Some(-1.0);
        a.zmax = Some(0.5);
        let v = a.program_args();
        assert_eq!(v["zmin"], -1.0);
        assert!(v["check"].is_null());
    }

    fn sample_args() -> GarmentArgs {
        GarmentArgs {
            body: "Body".into(),
            group: Some("Torso".into()),
            zmin: None,
            zmax: None,
            name: "Shirt".into(),
            offset: 0.008,
            thickness: 0.003,
            subdiv: 0,
            max_influences: 4,
            hide_body: false,
            drape: 0,
            morphs: false,
            check: None,
            save: None,
        }
    }
}
