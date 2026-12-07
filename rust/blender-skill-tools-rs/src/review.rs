//! `review-shots`: multi-angle Workbench renders tiled into one contact sheet (solid, random
//! colours to spot detached parts, wire for topology, material colours). Blender renders and
//! tiles the views; Rust owns the view and mode validation, output path and the grid layout.
//!
//! Residual: the render and sheet tiling (`BODY`) are Blender-side Python, because the renderer
//! and image buffers exist only in `bpy`. It is not a native port.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::path::Path;

use crate::bpy;
use crate::runner::run_program;

/// View names accepted by `--views`, in the order the original script listed them.
pub const VIEWS: [&str; 7] = [
    "front",
    "back",
    "right",
    "left",
    "top",
    "bottom",
    "three_quarter",
];
pub const MODES: [&str; 4] = ["solid", "random", "wire", "material"];

#[derive(Debug, Clone, Args)]
pub struct ReviewArgs {
    /// Objects to render (default: selected, else all visible meshes and curves).
    #[arg(long, num_args = 1..)]
    pub objects: Vec<String>,
    /// Output PNG (default: review_sheet.png beside the .blend). Views are written as `<stem>_<view>.png`.
    #[arg(long, default_value = "")]
    pub out: String,
    /// Views to render, in sheet order.
    #[arg(long, num_args = 1.., default_values_t = ["front".to_string(), "right".to_string(), "top".to_string(), "three_quarter".to_string()], value_parser = VIEWS)]
    pub views: Vec<String>,
    /// Colouring: solid, random (one colour per object/part), wire (topology), material.
    #[arg(long, default_value = "solid", value_parser = MODES)]
    pub mode: String,
    /// Square render size in pixels per view.
    #[arg(long, default_value_t = 512)]
    pub res: u32,
}

impl ReviewArgs {
    pub fn validate(&self) -> Result<()> {
        if self.res == 0 {
            bail!("--res must be at least 1");
        }
        Ok(())
    }
}

/// Sheet grid for `n` views: one row up to three views, then 2 columns for four, else 3.
/// Returns `(cols, rows)`.
pub fn grid(n: usize) -> (usize, usize) {
    let cols = match n {
        0..=3 => n.max(1),
        4 => 2,
        _ => 3,
    };
    (cols, n.div_ceil(cols).max(1))
}

/// Resolve `--out` the way Blender resolves `//` paths, so a relative `.blend` path works.
fn out_path(args: &ReviewArgs, blend: Option<&Path>) -> Result<String> {
    if args.out.is_empty() {
        return Ok(String::new());
    }
    Ok(bpy::abspath(&args.out, blend)?.display().to_string())
}

pub fn run(exe: &Path, blend: Option<&Path>, user_prefs: bool, args: &ReviewArgs) -> Result<Value> {
    let (cols, rows) = grid(args.views.len());
    let argv = json!({
        "objects": args.objects,
        "out": out_path(args, blend)?,
        "views": args.views,
        "mode": args.mode,
        "res": args.res,
        "cols": cols,
        "rows": rows,
    });
    let mut facts = run_program(exe, blend, user_prefs, &bpy::program(&argv, BODY))?;
    if let Value::Object(map) = &mut facts {
        map.insert("layout".into(), json!(format!("{cols}x{rows}")));
    }
    Ok(facts)
}

/// Blender-side render. Emits the sheet path and the per-view PNG paths.
const BODY: &str = r##"
import math
import os
import tempfile

import bmesh
import numpy as np
from mathutils import Vector

DIRS = {"front": (0, -1, 0.15), "back": (0, 1, 0.15), "right": (1, 0, 0.15), "left": (-1, 0, 0.15),
        "top": (0, -0.001, 1), "bottom": (0, 0.001, -1), "three_quarter": (1, -1, 0.6)}


def objects(names=None, types=("MESH",)):
    if names:
        missing = [n for n in names if n not in bpy.data.objects]
        if missing:
            raise KeyError(f"objects not found: {missing}")
        return [bpy.data.objects[n] for n in names]
    pool = [o for o in bpy.context.scene.objects if not types or o.type in types]
    sel = [o for o in pool if o.select_get()]
    return sel or [o for o in pool if o.visible_get()]


def _bounds(obs):
    bpy.context.view_layer.update()  # bound_box is stale on freshly built objects
    pts = [o.matrix_world @ Vector(c) for o in obs for c in o.bound_box]
    lo = Vector((min(p.x for p in pts), min(p.y for p in pts), min(p.z for p in pts)))
    hi = Vector((max(p.x for p in pts), max(p.y for p in pts), max(p.z for p in pts)))
    return (lo + hi) / 2, max((hi - lo).length / 2, 1e-3)


object_mode()
obs = objects(A["objects"] or None, types=("MESH", "CURVE", "FONT", "SURFACE", "CURVES", "VOLUME"))
if not obs:
    raise ValueError("nothing to render")
views, mode, res = A["views"], A["mode"], A["res"]
cols, rows = A["cols"], A["rows"]
sc = bpy.context.scene
out = A["out"] or os.path.join(
    os.path.dirname(bpy.data.filepath) or tempfile.gettempdir(), "review_sheet.png")
os.makedirs(os.path.dirname(out) or ".", exist_ok=True)

# snapshot settings we touch, restore after
r, sh = sc.render, sc.display.shading
saved = dict(engine=r.engine, rx=r.resolution_x, ry=r.resolution_y, pct=r.resolution_percentage,
             fp=r.filepath, cam=sc.camera, light=sh.light, color=sh.color_type,
             cavity=sh.show_cavity, outline=sh.show_object_outline, transp=r.film_transparent)
hidden = {o: o.hide_render for o in sc.objects}
temp = []
paths = []
try:
    for o in sc.objects:
        o.hide_render = o not in obs
    r.engine = "BLENDER_WORKBENCH"
    r.resolution_x = r.resolution_y = res
    r.resolution_percentage = 100
    r.film_transparent = False
    r.image_settings.media_type = "IMAGE"
    r.image_settings.file_format = "PNG"
    sh.light = "STUDIO"
    sh.show_cavity = mode in ("solid", "wire")
    sh.show_object_outline = True
    sh.color_type = {"random": "RANDOM", "material": "MATERIAL", "wire": "OBJECT"}.get(mode, "SINGLE")
    if mode == "wire":
        wire_t = _bounds(obs)[1] * 0.006
        for o in obs:
            if o.type != "MESH":
                continue
            w = o.copy()
            w.data = o.data
            w.modifiers.new("QA_Wire", "WIREFRAME").thickness = wire_t
            w.color = (0, 0, 0, 1)
            sc.collection.objects.link(w)
            temp.append(w)
            o.color = (0.8, 0.8, 0.8, 1)

    cam_data = bpy.data.cameras.new("QA_Cam")
    cam_data.lens = 50
    cam = bpy.data.objects.new("QA_Cam", cam_data)
    sc.collection.objects.link(cam)
    temp.append(cam)
    sc.camera = cam
    center, radius = _bounds(obs)
    fov = 2 * math.atan(cam_data.sensor_width / (2 * cam_data.lens))
    dist = radius / math.sin(fov / 2) * 1.05
    cam_data.clip_end = dist * 4
    cam_data.clip_start = dist / 1000
    for v in views:
        d = Vector(DIRS[v]).normalized()
        cam.location = center + d * dist
        cam.rotation_euler = (-d).to_track_quat("-Z", "Y").to_euler()
        p = os.path.splitext(out)[0] + f"_{v}.png"
        r.filepath = p
        bpy.ops.render.render(write_still=True)
        paths.append(p)

    # tile into a contact sheet
    imgs = []
    for p in paths:
        im = bpy.data.images.load(p, check_existing=False)
        a = np.empty(res * res * 4, dtype=np.float32)
        im.pixels.foreach_get(a)
        imgs.append(a.reshape(res, res, 4))
        bpy.data.images.remove(im)
    sheet = np.empty((rows * res, cols * res, 4), dtype=np.float32)
    sheet[:] = imgs[0][0, 0]  # unused cells take the render background, not white
    for i, a in enumerate(imgs):
        rr, cc = rows - 1 - i // cols, i % cols  # pixel rows are bottom-up
        sheet[rr * res:(rr + 1) * res, cc * res:(cc + 1) * res] = a
    im = bpy.data.images.new("QA_Sheet", cols * res, rows * res, alpha=True)
    im.pixels.foreach_set(sheet.ravel())
    im.filepath_raw = out
    im.file_format = "PNG"
    im.save()
    bpy.data.images.remove(im)
finally:
    for o in temp:
        data = o.data if o.type == "CAMERA" else None
        bpy.data.objects.remove(o)
        if data:
            bpy.data.cameras.remove(data)
    for o, h in hidden.items():
        o.hide_render = h
    r.engine, r.resolution_x, r.resolution_y = saved["engine"], saved["rx"], saved["ry"]
    r.resolution_percentage, r.filepath, sc.camera = saved["pct"], saved["fp"], saved["cam"]
    r.film_transparent = saved["transp"]
    sh.light, sh.color_type, sh.show_cavity = saved["light"], saved["color"], saved["cavity"]
    sh.show_object_outline = saved["outline"]
emit({"ok": True, "sheet": out, "views": paths, "order": views})
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_puts_up_to_three_views_in_one_row() {
        assert_eq!(grid(1), (1, 1));
        assert_eq!(grid(3), (3, 1));
    }

    #[test]
    fn grid_wraps_four_into_two_by_two_and_more_into_three_columns() {
        assert_eq!(grid(4), (2, 2));
        assert_eq!(grid(5), (3, 2));
        assert_eq!(grid(7), (3, 3));
    }

    #[test]
    fn validate_rejects_zero_resolution() {
        let args = ReviewArgs {
            objects: vec![],
            out: String::new(),
            views: vec!["front".into()],
            mode: "solid".into(),
            res: 0,
        };
        assert!(args.validate().is_err());
    }

    #[test]
    fn relative_out_resolves_against_blend_directory() -> Result<()> {
        let args = ReviewArgs {
            objects: vec![],
            out: "//review.png".into(),
            views: vec!["front".into()],
            mode: "solid".into(),
            res: 64,
        };
        let p = out_path(&args, Some(Path::new("/proj/shots/a.blend")))?;
        assert_eq!(p, "/proj/shots/review.png");
        Ok(())
    }
}
