//! `terrain`: game-ready terrain on a 2^n+1 grid from fBm, ridged or hills noise (or a heightmap
//! image), with thermal erosion, terraces, a flattened play area, ENV_Slope/ENV_Height attributes,
//! an auto slope/height material and 16-bit heightmap / RGBA splat exports. Rust owns the arguments,
//! validation and the engine-grid warning; Blender builds the mesh and runs the noise and erosion.
//!
//! Residual: the noise field, erosion, mesh build, material and exports (`BODY`) are Blender-side Python.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use crate::bpy;
use crate::runner::run_program;

/// Rock above this slope (degrees) and snow above this normalised height on gentler slopes.
pub const ROCK_DEG: f64 = 35.0;
pub const SNOW_H: f64 = 0.75;
/// Grids above this vertex count need tiling for engine import and LODs.
pub const ENGINE_RES_LIMIT: u32 = 1025;

#[derive(Debug, Clone, Args)]
pub struct TerrainArgs {
    /// Edge length (m).
    #[arg(long, default_value_t = 200.0)]
    pub size: f64,
    /// Vertices per side: use 2^n+1 (129, 257, 513, 1025) for 1:1 engine heightmaps.
    #[arg(long, default_value_t = 257)]
    pub res: u32,
    /// Height range (m).
    #[arg(long, default_value_t = 30.0)]
    pub height: f64,
    /// Noise type.
    #[arg(long = "type", default_value = "fbm", value_parser = ["fbm", "ridged", "hills"])]
    pub kind: String,
    /// Feature size (m).
    #[arg(long, default_value_t = 80.0)]
    pub scale: f64,
    /// Noise octaves.
    #[arg(long, default_value_t = 6)]
    pub octaves: u32,
    /// Noise seed.
    #[arg(long, default_value_t = 0)]
    pub seed: i64,
    /// Heightmap image instead of noise (grey value = height).
    #[arg(long)]
    pub heightmap: Option<String>,
    /// Thermal erosion steps (talus 33 degrees).
    #[arg(long, default_value_t = 0)]
    pub erosion: u32,
    /// Terrace step height (m); 0 disables.
    #[arg(long, default_value_t = 0.0)]
    pub terrace: f64,
    /// Flatten a play area: centre X, centre Y, radius (m).
    #[arg(long, num_args = 3, value_names = ["X", "Y", "RADIUS"], allow_hyphen_values = true)]
    pub flatten: Option<Vec<f64>>,
    /// Assign the slope/height material.
    #[arg(long)]
    pub material: bool,
    /// Export the height as 16-bit (.png for UE, .raw little-endian for Unity).
    #[arg(long)]
    pub export_heightmap: Option<String>,
    /// Export the RGBA splat map (R grass, G rock, B snow).
    #[arg(long)]
    pub export_splat: Option<String>,
    /// Object and mesh name.
    #[arg(long, default_value = "Terrain")]
    pub name: String,
    /// Save the .blend here after building (default: not saved).
    #[arg(long)]
    pub save: Option<PathBuf>,
}

impl TerrainArgs {
    pub fn validate(&self) -> Result<()> {
        if self.size <= 0.0 {
            bail!("--size must be positive");
        }
        if self.res < 2 {
            bail!("--res must be at least 2");
        }
        if self.scale <= 0.0 {
            bail!("--scale must be positive");
        }
        if self.terrace < 0.0 {
            bail!("--terrace must be non-negative");
        }
        if self
            .flatten
            .as_ref()
            .is_some_and(|f| f.len() != 3 || f[2].is_nan() || f[2] <= 0.0)
        {
            bail!("--flatten needs X Y and a positive RADIUS");
        }
        if self.name.is_empty() {
            bail!("--name must not be empty");
        }
        Ok(())
    }

    fn program_args(&self, blend: Option<&Path>) -> Result<Value> {
        let abs = |p: &str| -> Result<Value> {
            Ok(Value::String(bpy::abspath(p, blend)?.display().to_string()))
        };
        Ok(json!({
            "size": self.size,
            "res": self.res,
            "height": self.height,
            "type": self.kind,
            "scale": self.scale,
            "octaves": self.octaves,
            "seed": self.seed,
            "heightmap": self.heightmap,
            "erosion": self.erosion,
            "terrace": self.terrace,
            "flatten": self.flatten,
            "material": self.material,
            "export_heightmap": self.export_heightmap,
            "export_splat": self.export_splat,
            "name": self.name,
            "rock_deg": ROCK_DEG,
            "snow_h": SNOW_H,
            "save": match &self.save {
                Some(p) => abs(&p.display().to_string())?,
                None => Value::Null,
            },
        }))
    }
}

/// Warning for grids too large for one engine import, if any.
pub fn res_warning(res: u32) -> Option<&'static str> {
    (res > ENGINE_RES_LIMIT).then_some("res > 1025: split into tiles/chunks for engines and LODs")
}

pub fn run(
    exe: &Path,
    blend: Option<&Path>,
    user_prefs: bool,
    args: &TerrainArgs,
) -> Result<Value> {
    args.validate()?;
    let program = bpy::program(&args.program_args(blend)?, BODY);
    let mut report = run_program(exe, blend, user_prefs, &program)?;
    if let Some(w) = res_warning(args.res) {
        report["warning"] = Value::String(w.to_string());
    }
    Ok(report)
}

/// Blender-side program: noise or heightmap, erosion, terraces, flattening, mesh and attributes,
/// material and exports. Mirrors the original terrain.py numerics.
const BODY: &str = r##"
import math
import os
from mathutils import noise

ROCK_DEG, SNOW_H = A["rock_deg"], A["snow_h"]


def _node(tree, type_):
    return next((n for n in tree.nodes if n.type == type_), None)


def _noise_field(res, size, kind, scale, octaves, seed):
    off = Vector((seed * 31.7, seed * 17.3, seed * 7.1))
    xs = _np.linspace(-size / 2, size / 2, res)
    h = _np.empty((res, res), _np.float64)
    basis = "PERLIN_ORIGINAL"
    for j, y in enumerate(xs):
        for i, x in enumerate(xs):
            p = Vector((x / scale, y / scale, 0.0)) + off
            if kind == "ridged":
                h[j, i] = noise.ridged_multi_fractal(p, 1.0, 2.0, octaves, 1.0, 2.0, noise_basis=basis)
            elif kind == "hills":
                h[j, i] = noise.hetero_terrain(p, 1.0, 2.0, min(octaves, 4), 0.5, noise_basis=basis)
            else:
                h[j, i] = noise.fractal(p, 1.0, 2.0, octaves, noise_basis=basis)
    return h


def _heightmap(path, res):
    img = bpy.data.images.load(bpy.path.abspath(path), check_existing=True)
    img.colorspace_settings.is_data = True
    w, hgt = img.size
    a = _np.empty(w * hgt * 4, _np.float32)
    img.pixels.foreach_get(a)
    a = a.reshape(hgt, w, 4)[..., 0]
    yi = _np.linspace(0, hgt - 1, res).round().astype(int)
    xi = _np.linspace(0, w - 1, res).round().astype(int)
    return a[_np.ix_(yi, xi)].astype(_np.float64)


def _erode(h, cell, steps, talus_deg=33.0, rate=0.25):
    talus = math.tan(math.radians(talus_deg)) * cell
    for _ in range(steps):
        move = _np.zeros_like(h)
        for ax, sh in ((0, 1), (0, -1), (1, 1), (1, -1)):
            nb = _np.roll(h, sh, axis=ax)
            d = h - nb - talus
            d[d < 0] = 0
            if ax == 0:
                d[0 if sh == 1 else -1, :] = 0
            else:
                d[:, 0 if sh == 1 else -1] = 0
            m = d * rate * 0.25
            move -= m
            move += _np.roll(m, -sh, axis=ax)
        h = h + move
    return h


def _slope_deg(h, cell):
    gy, gx = _np.gradient(h, cell)
    return _np.degrees(_np.arctan(_np.hypot(gx, gy)))


def _material(name):
    mat = bpy.data.materials.get(name) or bpy.data.materials.new(name)
    nt = mat.node_tree
    bsdf = _node(nt, "BSDF_PRINCIPLED")
    for n in [n for n in nt.nodes if n.name.startswith("ENV_T_")]:
        nt.nodes.remove(n)

    def nn(t, **kw):
        n = nt.nodes.new(t)
        n.name = "ENV_T_" + n.name
        for k, v in kw.items():
            setattr(n, k, v)
        return n
    sl = nn("ShaderNodeAttribute", attribute_type="GEOMETRY", attribute_name="ENV_Slope")
    ht = nn("ShaderNodeAttribute", attribute_type="GEOMETRY", attribute_name="ENV_Height")
    tc = nn("ShaderNodeTexCoord")
    nz = nn("ShaderNodeTexNoise")
    nt.links.new(tc.outputs["Object"], nz.inputs["Vector"])
    nz.inputs["Scale"].default_value = 0.15
    nz.inputs["Detail"].default_value = 6.0

    def ramp(src, lo, hi):
        m = nn("ShaderNodeMapRange", clamp=True)
        add = nn("ShaderNodeMath", operation="MULTIPLY_ADD")
        nt.links.new(nz.outputs["Factor"], add.inputs[0])
        add.inputs[1].default_value = 0.12
        nt.links.new(src, add.inputs[2])
        nt.links.new(add.outputs[0], m.inputs[0])
        m.inputs[1].default_value, m.inputs[2].default_value = lo, hi
        return m.outputs[0]
    rock = ramp(sl.outputs["Fac"], ROCK_DEG / 90 - 0.03, ROCK_DEG / 90 + 0.03)
    snow = ramp(ht.outputs["Fac"], SNOW_H - 0.03, SNOW_H + 0.03)
    snow_ok = nn("ShaderNodeMath", operation="MULTIPLY")
    nt.links.new(snow, snow_ok.inputs[0])
    nt.links.new(ramp(sl.outputs["Fac"], 0.5, 0.42), snow_ok.inputs[1])

    def mix(fac, a, b):
        m = nn("ShaderNodeMix", data_type="RGBA")
        nt.links.new(fac, m.inputs[0])
        for i, v in ((6, a), (7, b)):
            if isinstance(v, bpy.types.NodeSocket):
                nt.links.new(v, m.inputs[i])
            else:
                m.inputs[i].default_value = v
        return m.outputs[2]
    grass = mix(nz.outputs["Factor"], (0.045, 0.075, 0.02, 1), (0.08, 0.1, 0.03, 1))
    col = mix(snow_ok.outputs[0], mix(rock, grass, (0.2, 0.18, 0.16, 1)), (0.8, 0.82, 0.86, 1))
    nt.links.new(col, bsdf.inputs["Base Color"])
    rough = mix(rock, (0.85, 0.85, 0.85, 1), (0.7, 0.7, 0.7, 1))
    bw = nn("ShaderNodeRGBToBW")
    nt.links.new(rough, bw.inputs[0])
    nt.links.new(bw.outputs[0], bsdf.inputs["Roughness"])
    return mat


def _save_png16(path, rgba, res, bw):
    img = bpy.data.images.new(os.path.basename(path), res, res, alpha=not bw, float_buffer=True)
    img.colorspace_settings.is_data = True
    img.pixels.foreach_set(rgba.astype(_np.float32).ravel())
    sc = bpy.context.scene
    st, vt = sc.render.image_settings, sc.view_settings.view_transform
    prev = (st.file_format, st.color_mode, st.color_depth)
    st.file_format, st.color_mode, st.color_depth = "PNG", "BW" if bw else "RGBA", "16"
    sc.view_settings.view_transform = "Raw"
    try:
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
        img.save_render(path, scene=sc)
    finally:
        st.file_format, st.color_mode, st.color_depth = prev
        sc.view_settings.view_transform = vt
        bpy.data.images.remove(img)
    return path


def build(size, res, height, kind, scale, octaves, seed, heightmap, erosion, terrace, flatten,
          material, export_heightmap, export_splat, name):
    object_mode()
    cell = size / (res - 1)
    h = _heightmap(heightmap, res) if heightmap else _noise_field(res, size, kind, scale, octaves, seed)
    h = (h - h.min()) / max(_np.ptp(h), 1e-9) * height
    if erosion:
        h = _erode(h, cell, int(erosion))
    if terrace > 0:
        frac = (h / terrace) % 1.0
        h = (_np.floor(h / terrace) + _np.clip((frac - 0.75) / 0.25, 0, 1)) * terrace
    xs = _np.linspace(-size / 2, size / 2, res)
    X, Y = _np.meshgrid(xs, xs)
    if flatten:
        cx, cy, rad = flatten
        d = _np.hypot(X - cx, Y - cy)
        target = h[_np.abs(d) <= rad].mean() if (d <= rad).any() else h.mean()
        w = _np.clip((d - rad) / (rad * 0.6), 0, 1)
        w = w * w * (3 - 2 * w)
        h = target + (h - target) * w
    slope = _slope_deg(h, cell)
    hn = (h - h.min()) / max(_np.ptp(h), 1e-9)
    me = bpy.data.meshes.get(name) or bpy.data.meshes.new(name)
    me.clear_geometry()
    me.vertices.add(res * res)
    me.vertices.foreach_set("co", _np.stack([X, Y, h], -1).astype(_np.float32).ravel())
    q = _np.arange(res * res).reshape(res, res)
    quads = _np.stack([q[:-1, :-1], q[:-1, 1:], q[1:, 1:], q[1:, :-1]], -1).reshape(-1, 4)
    me.loops.add(quads.size)
    me.loops.foreach_set("vertex_index", quads.ravel().astype(_np.int32))
    me.polygons.add(len(quads))
    me.polygons.foreach_set("loop_start", _np.arange(0, quads.size, 4, dtype=_np.int32))
    me.update()
    me.validate()
    uv = me.uv_layers.new(name="UVMap")
    uvs = _np.stack([(X + size / 2) / size, (Y + size / 2) / size], -1).reshape(-1, 2)
    uv.uv.foreach_set("vector", uvs[quads.ravel()].astype(_np.float32).ravel())
    for an, val in (("ENV_Slope", slope / 90.0), ("ENV_Height", hn)):
        at = me.attributes.get(an) or me.attributes.new(an, "FLOAT", "POINT")
        at.data.foreach_set("value", val.astype(_np.float32).ravel())
    me.shade_smooth()
    ob = bpy.data.objects.get(name)
    if ob is None:
        ob = bpy.data.objects.new(name, me)
        bpy.context.scene.collection.objects.link(ob)
    elif ob.data != me:
        ob.data = me
    res_d = {"ok": True, "object": ob.name, "size_m": size, "res": res, "cell_m": round(cell, 4),
             "tris": int(len(quads) * 2), "height_range_m": [round(float(h.min()), 3), round(float(h.max()), 3)],
             "slope_mean_deg": round(float(slope.mean()), 2), "rock_pct": round(float((slope > ROCK_DEG).mean()) * 100, 1)}
    if material:
        mat = _material("M_" + name)
        me.materials.clear()
        me.materials.append(mat)
        res_d["material"] = mat.name
    if export_heightmap:
        path = bpy.path.abspath(export_heightmap)
        if path.lower().endswith(".raw"):
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            _np.round(hn * 65535).astype("<u2").tofile(path)
            res_d["heightmap"] = path
        else:
            g = _np.repeat(hn[..., None], 4, -1)
            g[..., 3] = 1
            res_d["heightmap"] = _save_png16(path, g, res, True)
        res_d["heightmap_z_scale_m"] = round(float(_np.ptp(h)), 4)
    if export_splat:
        rock = _np.clip((slope - ROCK_DEG + 2) / 4, 0, 1)
        snow = _np.clip((hn - SNOW_H + 0.03) / 0.06, 0, 1) * _np.clip((40 - slope) / 4, 0, 1) * (1 - rock)
        grass = _np.clip(1 - rock - snow, 0, 1)
        res_d["splat"] = _save_png16(bpy.path.abspath(export_splat), _np.stack([grass, rock, snow, _np.ones_like(grass)], -1), res, False)
    return res_d


res_d = build(A["size"], A["res"], A["height"], A["type"], A["scale"], A["octaves"], A["seed"], A["heightmap"],
              A["erosion"], A["terrace"], A["flatten"], A["material"], A["export_heightmap"], A["export_splat"],
              A["name"])
if A["save"]:
    bpy.ops.wm.save_as_mainfile(filepath=A["save"])
    res_d["saved"] = A["save"]
emit(res_d)
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner;

    fn args() -> TerrainArgs {
        TerrainArgs {
            size: 200.0,
            res: 257,
            height: 30.0,
            kind: "fbm".into(),
            scale: 80.0,
            octaves: 6,
            seed: 0,
            heightmap: None,
            erosion: 0,
            terrace: 0.0,
            flatten: None,
            material: false,
            export_heightmap: None,
            export_splat: None,
            name: "Terrain".into(),
            save: None,
        }
    }

    #[test]
    fn rejects_degenerate_grids_and_scales() {
        assert!(TerrainArgs { res: 1, ..args() }.validate().is_err());
        assert!(
            TerrainArgs {
                size: 0.0,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            TerrainArgs {
                scale: 0.0,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            TerrainArgs {
                terrace: -1.0,
                ..args()
            }
            .validate()
            .is_err()
        );
        assert!(
            TerrainArgs {
                flatten: Some(vec![0.0, 0.0, -2.0]),
                ..args()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn engine_grid_warning_only_above_limit() {
        assert!(res_warning(1025).is_none());
        assert!(res_warning(1026).is_some());
    }

    #[test]
    fn program_args_carry_type_and_resolve_relative_export() -> Result<()> {
        let v = TerrainArgs {
            kind: "ridged".into(),
            export_splat: Some("//T_Splat.png".into()),
            ..args()
        }
        .program_args(Some(Path::new("/proj/a.blend")))?;
        assert_eq!(v["type"], "ridged");
        assert_eq!(v["rock_deg"], ROCK_DEG);
        assert!(v["save"].is_null());
        assert_eq!(v["export_splat"], "//T_Splat.png");
        Ok(())
    }

    #[test]
    fn flatten_radius_must_be_positive_and_finite() {
        for radius in [0.0, -2.0, f64::NAN] {
            assert!(
                TerrainArgs {
                    flatten: Some(vec![0.0, 0.0, radius]),
                    ..args()
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            TerrainArgs {
                flatten: Some(vec![0.0, 0.0, 3.0]),
                ..args()
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    #[ignore = "needs a Blender install; run with --ignored"]
    fn existing_object_with_other_mesh_name_gets_the_terrain_mesh() -> Result<()> {
        let exe = runner::locate()?;
        let dir = std::env::temp_dir().join(format!("terrain-assoc-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let fixture = dir.join("in.blend");
        let saved = dir.join("out.blend");
        let setup = format!(
            "import bpy; me = bpy.data.meshes.new('OldMesh'); ob = bpy.data.objects.new('Terrain', me); bpy.context.scene.collection.objects.link(ob); bpy.ops.wm.save_as_mainfile(filepath={:?})",
            fixture.display().to_string()
        );
        runner::run_expr(&exe, None, false, &setup)?;
        let args = TerrainArgs {
            res: 9,
            save: Some(saved.clone()),
            ..args()
        };
        run(&exe, Some(&fixture), false, &args)?;
        let check = runner::run_expr(
            &exe,
            Some(&saved),
            false,
            "import bpy; print('MESH=' + bpy.data.objects['Terrain'].data.name)",
        )?;
        assert!(check.contains("MESH=Terrain"), "{check}");
        Ok(())
    }
}
