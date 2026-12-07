//! Scene hygiene audit (port of `blender-scene-setup/scripts/scene_audit.py`): units, scale and
//! rotation, default and duplicate names, scene-root objects, materials, images, orphans and
//! far-off origins. Blender emits raw facts and runs the requested fixes in the same session;
//! the classification and report are Rust.

use std::path::Path;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::blender::{self, emit_result};
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s, ternary,
    tuple,
};

const EPS: f64 = 1e-4;

/// Object types whose scale is checked for being unapplied or negative.
const SCALED_TYPES: [&str; 5] = ["MESH", "CURVE", "ARMATURE", "FONT", "SURFACE"];

/// Names Blender gives new objects; matched with an optional `.NNN` suffix.
const DEFAULT_BASES: [&str; 18] = [
    "Cube",
    "Plane",
    "Sphere",
    "Cylinder",
    "Cone",
    "Torus",
    "Suzanne",
    "Circle",
    "Icosphere",
    "Mesh",
    "Empty",
    "Armature",
    "Camera",
    "Light",
    "Material",
    "Object",
    "BezierCurve",
    "Text",
];

/// Optional fixes, applied in this fixed order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// Purge orphan data blocks.
    Purge,
    /// Apply rotation and scale on single-user meshes that have them.
    Scale,
    /// Make image and library paths relative to the .blend.
    Paths,
}

impl Fix {
    pub fn parse(v: &str) -> Result<Self> {
        Ok(match v {
            "purge" => Fix::Purge,
            "scale" => Fix::Scale,
            "paths" => Fix::Paths,
            other => bail!("unknown fix {other:?} (use purge|scale|paths)"),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Objects to audit; empty means selected, else visible objects of any type.
    pub objects: Vec<String>,
    pub fix: Vec<Fix>,
    pub save: Option<String>,
}

#[derive(Deserialize)]
pub struct UnitFacts {
    system: String,
    scale_length: f64,
    length_unit: String,
}

#[derive(Deserialize)]
pub struct ObjectFacts {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    scale: [f64; 3],
    rotation_euler: [f64; 3],
    dimensions: [f64; 3],
    /// The eight local bounding-box corners; empty for non-mesh objects.
    bound_box: Vec<[f64; 3]>,
    vertices: u64,
    slots: u64,
    empty_slots: u64,
    data_users: u64,
    in_scene_root: bool,
}

#[derive(Deserialize)]
pub struct ImageFacts {
    name: String,
    packed: bool,
    exists: bool,
    filepath: String,
}

#[derive(Deserialize)]
pub struct Facts {
    units: UnitFacts,
    blend_path: String,
    objects: Vec<ObjectFacts>,
    images: Vec<ImageFacts>,
    orphans: u64,
    libraries: Vec<String>,
    fixed: Vec<String>,
}

fn eps() -> Expr {
    float(EPS)
}

/// `any(<pred> for v in <seq>)`, with `pred` written in terms of `v`.
fn any_over(seq: Expr, pred: Expr) -> Expr {
    call("any", vec![pos(comp(pred, name("v"), seq, None))])
}

/// `abs(v - 1) > EPS`.
fn off_unit() -> Expr {
    call("abs", vec![pos(name("v").sub(int(1)))]).gt(eps())
}

/// `abs(v) > EPS`.
fn off_zero() -> Expr {
    call("abs", vec![pos(name("v"))]).gt(eps())
}

/// `_count_orphans()`: data blocks with zero users across the purgeable collections.
fn def_count_orphans(b: &mut Block) {
    b.def("_count_orphans", &[], |d| {
        d.set("_n", int(0));
        let kinds = tuple(
            [
                "meshes",
                "materials",
                "images",
                "node_groups",
                "actions",
                "textures",
            ]
            .iter()
            .map(|k| s(k))
            .collect(),
        );
        d.for_(name("_c"), kinds, |f| {
            f.for_(
                name("_d"),
                call(
                    "getattr",
                    vec![pos(name("bpy").attr("data")), pos(name("_c"))],
                ),
                |g| {
                    g.if_(name("_d").attr("users").eq(int(0)), |h| {
                        h.aug(name("_n"), "+", int(1));
                    });
                },
            );
        });
        d.ret(name("_n"));
    });
}

/// `_apply_rot_scale(ob)`: bakes rotation and scale into single-user mesh data, keeping children
/// in place. Returns whether it applied.
fn def_apply_rot_scale(b: &mut Block) {
    let loc_rot_scale = || {
        name("mathutils").attr("Matrix").method(
            "LocRotScale",
            vec![
                pos(none()),
                pos(name("_d").at(int(1))),
                pos(name("_d").at(int(2))),
            ],
        )
    };
    b.def("_apply_rot_scale", &["ob"], |d| {
        d.if_(
            name("ob")
                .attr("type")
                .ne(s("MESH"))
                .or(name("ob").attr("data").attr("users").gt(int(1))),
            |t| {
                t.ret(boolean(false));
            },
        );
        d.set(
            "_d",
            name("ob").attr("matrix_basis").method("decompose", vec![]),
        );
        d.expr(
            name("ob")
                .attr("data")
                .method("transform", vec![pos(loc_rot_scale())]),
        );
        d.assign(
            name("ob").attr("matrix_basis"),
            name("mathutils")
                .attr("Matrix")
                .method("Translation", vec![pos(name("_d").at(int(0)))]),
        );
        d.for_(name("c"), name("ob").attr("children"), |f| {
            f.assign(
                name("c").attr("matrix_parent_inverse"),
                loc_rot_scale().bin("@", name("c").attr("matrix_parent_inverse")),
            );
        });
        d.ret(boolean(true));
    });
}

/// Blender program: gather raw facts, run the requested fixes, optionally save, then emit.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.import("os");
    b.import("mathutils");
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", &o.objects, &[]);
    def_count_orphans(&mut b);
    def_apply_rot_scale(&mut b);

    let scene = name("bpy").attr("context").attr("scene");
    b.set(
        "_units",
        dict(vec![
            (
                s("system"),
                scene.clone().attr("unit_settings").attr("system"),
            ),
            (
                s("scale_length"),
                scene.clone().attr("unit_settings").attr("scale_length"),
            ),
            (
                s("length_unit"),
                scene.clone().attr("unit_settings").attr("length_unit"),
            ),
        ]),
    );

    b.set("_rows", list(vec![]));
    b.for_(name("ob"), name("_obs"), |f| {
        let mesh = name("ob").attr("type").eq(s("MESH"));
        let bound_box = ternary(
            mesh.clone(),
            comp(
                call("list", vec![pos(name("c"))]),
                name("c"),
                name("ob").attr("bound_box"),
                None,
            ),
            list(vec![]),
        );
        let empty_slots = call(
            "len",
            vec![pos(comp(
                name("_s"),
                name("_s"),
                name("ob").attr("material_slots"),
                Some(name("_s").attr("material").eq(none())),
            ))],
        );
        f.expr(
            name("_rows").method(
                "append",
                vec![pos(dict(vec![
                    (s("name"), name("ob").attr("name")),
                    (s("type"), name("ob").attr("type")),
                    (
                        s("scale"),
                        call("list", vec![pos(name("ob").attr("scale"))]),
                    ),
                    (
                        s("rotation_euler"),
                        call("list", vec![pos(name("ob").attr("rotation_euler"))]),
                    ),
                    (
                        s("dimensions"),
                        call("list", vec![pos(name("ob").attr("dimensions"))]),
                    ),
                    (s("bound_box"), bound_box),
                    (
                        s("vertices"),
                        ternary(
                            mesh,
                            call("len", vec![pos(name("ob").attr("data").attr("vertices"))]),
                            int(0),
                        ),
                    ),
                    (
                        s("slots"),
                        call("len", vec![pos(name("ob").attr("material_slots"))]),
                    ),
                    (s("empty_slots"), empty_slots),
                    (
                        s("data_users"),
                        ternary(
                            name("ob").attr("data"),
                            name("ob").attr("data").attr("users"),
                            int(0),
                        ),
                    ),
                    (
                        s("in_scene_root"),
                        name("ob")
                            .attr("name")
                            .is_in(scene.clone().attr("collection").attr("objects")),
                    ),
                ]))],
            ),
        );
    });

    b.set("_imgs", list(vec![]));
    b.for_(name("im"), name("bpy").attr("data").attr("images"), |f| {
        f.if_(name("im").attr("source").eq(s("FILE")), |g| {
            g.expr(name("_imgs").method(
                "append",
                vec![pos(dict(vec![
                    (s("name"), name("im").attr("name")),
                    (
                        s("packed"),
                        call("bool", vec![pos(name("im").attr("packed_file"))]),
                    ),
                    (
                        s("exists"),
                        name("os").attr("path").method(
                            "exists",
                            vec![pos(name("bpy").attr("path").method(
                                "abspath",
                                vec![pos(name("im").attr("filepath"))],
                            ))],
                        ),
                    ),
                    (s("filepath"), name("im").attr("filepath")),
                ]))],
            ));
        });
    });

    b.set("_orphans", call("_count_orphans", vec![]));
    b.set("_fixed", list(vec![]));

    if o.fix.contains(&Fix::Purge) {
        b.expr(
            name("bpy")
                .attr("data")
                .method("orphans_purge", vec![kw("do_recursive", boolean(true))]),
        );
        let purged = name("_orphans").sub(call("_count_orphans", vec![]));
        b.expr(name("_fixed").method(
            "append",
            vec![pos(s("purged ").add(call("str", vec![pos(purged)])).add(s(" orphan blocks")))],
        ));
    }

    if o.fix.contains(&Fix::Scale) {
        b.set("_applied", int(0));
        b.for_(name("ob"), name("_obs"), |f| {
            let needs_apply = name("ob").attr("type").eq(s("MESH")).and(
                any_over(name("ob").attr("scale"), off_unit())
                    .or(any_over(name("ob").attr("rotation_euler"), off_zero())),
            );
            f.if_(needs_apply, |g| {
                g.if_(call("_apply_rot_scale", vec![pos(name("ob"))]), |h| {
                    h.aug(name("_applied"), "+", int(1));
                });
            });
        });
        b.expr(
            name("bpy")
                .attr("context")
                .attr("view_layer")
                .method("update", vec![]),
        );
        b.expr(name("_fixed").method(
            "append",
            vec![pos(s("applied rot/scale on ")
                .add(call("str", vec![pos(name("_applied"))]))
                .add(s(" meshes")))],
        ));
    }

    if o.fix.contains(&Fix::Paths) {
        b.if_(name("bpy").attr("data").attr("filepath"), |f| {
            f.expr(
                name("bpy")
                    .attr("ops")
                    .attr("file")
                    .method("make_paths_relative", vec![]),
            );
            f.expr(name("_fixed").method("append", vec![pos(s("paths made relative"))]));
        });
    }

    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
    }

    b.push(emit_result(vec![
        ("units", name("_units")),
        ("blend_path", name("bpy").attr("data").attr("filepath")),
        ("objects", name("_rows")),
        ("images", name("_imgs")),
        ("orphans", name("_orphans")),
        (
            "libraries",
            comp(
                name("lib").attr("filepath"),
                name("lib"),
                name("bpy").attr("data").attr("libraries"),
                None,
            ),
        ),
        ("fixed", name("_fixed")),
    ]));
    b
}

/// The base name of `name.NNN` (three trailing digits), if it has that suffix.
fn numeric_suffix_base(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    let n = bytes.len();
    (n >= 4 && bytes[n - 4] == b'.' && bytes[n - 3..].iter().all(u8::is_ascii_digit))
        .then(|| &name[..n - 4])
}

/// Matches `^(Cube|Plane|...)(\.\d{3})?$`.
fn is_default_name(name: &str) -> bool {
    let base = numeric_suffix_base(name).unwrap_or(name);
    DEFAULT_BASES.contains(&base)
}

/// Origin farther from the bounding-box centre than twice the object's size, in world scale.
fn origin_far(ob: &ObjectFacts) -> bool {
    let mut centre = [0.0f64; 3];
    for corner in &ob.bound_box {
        for (acc, v) in centre.iter_mut().zip(corner) {
            *acc += v;
        }
    }
    let length = centre.iter().map(|v| (v / 8.0).powi(2)).sum::<f64>().sqrt();
    let max_scale = ob.scale.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let max_dim = ob
        .dimensions
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let dim = if max_dim == 0.0 { 1.0 } else { max_dim };
    length * max_scale > 2.0 * dim
}

/// Builds the report from the emitted facts.
pub fn report(facts: &Facts, saved: Option<&str>) -> Result<Value> {
    let mut unapplied_scale = Vec::new();
    let mut negative_scale = Vec::new();
    let mut rotated = Vec::new();
    let mut default_names = Vec::new();
    let mut duplicate_suffix = Vec::new();
    let mut in_scene_root = Vec::new();
    let mut no_material = Vec::new();
    let mut empty_material_slots = Vec::new();
    let mut multi_user_mesh = Vec::new();
    let mut origin_far_names = Vec::new();

    for ob in &facts.objects {
        let n = ob.name.as_str();
        if SCALED_TYPES.contains(&ob.kind.as_str()) {
            if ob.scale.iter().any(|v| (v - 1.0).abs() > EPS) {
                unapplied_scale.push(n);
            }
            if ob.scale[0] * ob.scale[1] * ob.scale[2] < 0.0 {
                negative_scale.push(n);
            }
            if ob.kind == "MESH" && ob.rotation_euler.iter().any(|v| v.abs() > EPS) {
                rotated.push(n);
            }
        }
        if is_default_name(n) {
            default_names.push(n);
        } else if numeric_suffix_base(n).is_some() {
            duplicate_suffix.push(n);
        }
        if ob.in_scene_root && ob.kind != "CAMERA" && ob.kind != "LIGHT" {
            in_scene_root.push(n);
        }
        if ob.kind == "MESH" {
            if ob.slots == 0 {
                no_material.push(n);
            } else if ob.empty_slots > 0 {
                empty_material_slots.push(n);
            }
            if ob.data_users > 1 {
                multi_user_mesh.push(n);
            }
            if ob.vertices > 0 && origin_far(ob) {
                origin_far_names.push(n);
            }
        }
    }

    let mut issues = Map::new();
    for (key, names) in [
        ("unapplied_scale", unapplied_scale),
        ("negative_scale", negative_scale),
        ("rotated", rotated),
        ("default_names", default_names),
        ("duplicate_suffix", duplicate_suffix),
        ("in_scene_root", in_scene_root),
        ("no_material", no_material),
        ("empty_material_slots", empty_material_slots),
        ("multi_user_mesh", multi_user_mesh),
        ("origin_far", origin_far_names),
    ] {
        if !names.is_empty() {
            issues.insert(key.to_owned(), json!(names));
        }
    }

    let blend_loaded = !facts.blend_path.is_empty();
    let mut packed = 0u64;
    let mut missing = Vec::new();
    let mut absolute_paths = Vec::new();
    for im in &facts.images {
        if im.packed {
            packed += 1;
        } else if !im.exists {
            missing.push(im.name.as_str());
        } else if !im.filepath.starts_with("//") && blend_loaded {
            absolute_paths.push(im.name.as_str());
        }
    }

    let units = &facts.units;
    let warn = if units.system == "METRIC" && (units.scale_length - 1.0).abs() < EPS {
        Value::Null
    } else {
        json!("non-default units: confirm target engine expects this")
    };

    let mut out = json!({
        "ok": true,
        "units": {
            "system": units.system,
            "scale_length": units.scale_length,
            "length": units.length_unit,
            "warn": warn,
        },
        "objects": facts.objects.len(),
        "issues": issues,
        "images": {"missing": missing, "packed": packed, "absolute_paths": absolute_paths},
        "orphans": facts.orphans,
        "linked_libraries": facts.libraries,
        "fixed": facts.fixed,
    });
    if let Some(path) = saved {
        out["saved"] = json!(path);
    }
    Ok(out)
}

/// `scene-audit` entry: run the Blender program and build the report.
pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    let value = blender::execute(program(o), blend)?;
    let facts: Facts = serde_json::from_value(value)?;
    report(&facts, o.save.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_names_allow_only_blender_bases_with_optional_suffix() {
        assert!(is_default_name("Cube"));
        assert!(is_default_name("Cube.001"));
        assert!(!is_default_name("Cube.1"));
        assert!(!is_default_name("MyCube"));
        assert!(!is_default_name("Cube.001x"));
    }

    #[test]
    fn numeric_suffix_requires_exactly_three_digits() {
        assert_eq!(numeric_suffix_base("Wall.002"), Some("Wall"));
        assert_eq!(numeric_suffix_base("Wall.0002"), None);
        assert_eq!(numeric_suffix_base("Wall.a02"), None);
    }
}
