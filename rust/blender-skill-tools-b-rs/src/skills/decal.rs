//! Mesh decal conforming to a surface without z-fighting (port of
//! `blender-texturing/scripts/decal.py`): a subdivided plane placed at the closest surface point,
//! shrinkwrapped a fixed offset above it, parented to the target, with an alpha material and no
//! shadow. The gap to the target is measured and the grid refined when flat triangles dip over a
//! convex crease. Blender applies the geometry; Rust validates options and builds the program.

use std::path::PathBuf;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers::{self, first_or_none};
use crate::py::{
    Block, Expr, boolean, call, comp, float, int, kw, list, name, none, pos, s, ternary, tuple,
};

#[derive(Debug, Clone)]
pub struct Options {
    /// Object the decal conforms to.
    pub target: String,
    /// World point near the surface where the decal is placed.
    pub at: [f64; 3],
    /// Image file (`//` is blend-relative); when absent a flat `color` is used.
    pub image: Option<String>,
    /// Linear RGB used when there is no image.
    pub color: [f64; 3],
    /// Width in metres; height follows the image aspect.
    pub size: f64,
    /// Degrees about the surface normal.
    pub rotation: f64,
    /// Metres above the surface.
    pub offset: f64,
    /// Starting grid subdivisions; doubles (up to 128) while the gap is too small.
    pub subdiv: i64,
    /// Object name; default `DC_<image stem>` or `DC_Decal`.
    pub name: Option<String>,
    /// Save the .blend after the decal is built.
    pub save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    pub blend: Option<PathBuf>,
}

/// `os.path.splitext(os.path.basename(image))[0]`.
fn image_stem(image: &str) -> String {
    let base = image.rsplit(['/', '\\']).next().unwrap_or(image);
    match base.rfind('.') {
        Some(i) if i > 0 => base[..i].to_owned(),
        _ => base.to_owned(),
    }
}

/// The object name the decal is created under.
pub fn decal_name(o: &Options) -> String {
    o.name.clone().unwrap_or_else(|| match &o.image {
        Some(img) => format!("DC_{}", image_stem(img)),
        None => "DC_Decal".to_owned(),
    })
}

/// `_material(name, image, color)`: alpha-driven Principled material, or a flat base colour.
fn def_material(b: &mut Block) {
    b.def("_material", &["name", "image", "color"], |d| {
        d.set(
            "mat",
            name("bpy")
                .attr("data")
                .attr("materials")
                .method("get", vec![pos(name("name"))])
                .or(name("bpy")
                    .attr("data")
                    .attr("materials")
                    .method("new", vec![pos(name("name"))])),
        );
        d.set("nt", name("mat").attr("node_tree"));
        d.set(
            "bsdf",
            first_or_none(comp(
                name("n"),
                name("n"),
                name("nt").attr("nodes"),
                Some(name("n").attr("type").eq(s("BSDF_PRINCIPLED"))),
            )),
        );
        d.assign(
            name("bsdf")
                .attr("inputs")
                .at(s("Roughness"))
                .attr("default_value"),
            float(0.5),
        );
        d.if_else(
            name("image"),
            |t| {
                t.set(
                    "tex",
                    first_or_none(comp(
                        name("n"),
                        name("n"),
                        name("nt").attr("nodes"),
                        Some(name("n").attr("type").eq(s("TEX_IMAGE"))),
                    ))
                    .or(name("nt")
                        .attr("nodes")
                        .method("new", vec![pos(s("ShaderNodeTexImage"))])),
                );
                t.assign(name("tex").attr("image"), name("image"));
                // no smeared border pixels
                t.assign(name("tex").attr("extension"), s("CLIP"));
                t.assign(
                    name("tex").attr("location"),
                    tuple(vec![
                        name("bsdf").attr("location").attr("x").sub(int(320)),
                        name("bsdf").attr("location").attr("y"),
                    ]),
                );
                t.expr(name("nt").attr("links").method(
                    "new",
                    vec![
                        pos(name("tex").attr("outputs").at(s("Color"))),
                        pos(name("bsdf").attr("inputs").at(s("Base Color"))),
                    ],
                ));
                t.expr(name("nt").attr("links").method(
                    "new",
                    vec![
                        pos(name("tex").attr("outputs").at(s("Alpha"))),
                        pos(name("bsdf").attr("inputs").at(s("Alpha"))),
                    ],
                ));
            },
            |e| {
                e.assign(
                    name("bsdf")
                        .attr("inputs")
                        .at(s("Base Color"))
                        .attr("default_value"),
                    tuple(vec![
                        name("color").at(int(0)),
                        name("color").at(int(1)),
                        name("color").at(int(2)),
                        float(1.0),
                    ]),
                );
            },
        );
        // sorts correctly in EEVEE; glTF exports alpha from the Alpha link
        d.assign(name("mat").attr("surface_render_method"), s("DITHERED"));
        d.assign(name("mat").attr("use_backface_culling"), boolean(true));
        d.ret(name("mat"));
    });
}

/// `_grid(me, subdiv, w, h)`: a UV'd grid of `subdiv` segments per side, scaled to `w` x `h`.
fn def_grid(b: &mut Block) {
    b.def("_grid", &["me", "subdiv", "w", "h"], |d| {
        d.set("bm", call("bmesh.new", vec![]));
        // calc_uvs only fills an existing layer
        d.expr(
            name("bm")
                .attr("loops")
                .attr("layers")
                .attr("uv")
                .method("new", vec![pos(s("UVMap"))]),
        );
        d.expr(call(
            "bmesh.ops.create_grid",
            vec![
                pos(name("bm")),
                kw("x_segments", name("subdiv")),
                kw("y_segments", name("subdiv")),
                kw("size", float(0.5)),
                kw("calc_uvs", boolean(true)),
            ],
        ));
        d.expr(call(
            "bmesh.ops.scale",
            vec![
                pos(name("bm")),
                kw("vec", tuple(vec![name("w"), name("h"), int(1)])),
                kw("verts", name("bm").attr("verts")),
            ],
        ));
        d.expr(name("bm").method("to_mesh", vec![pos(name("me"))]));
        d.expr(name("bm").method("free", vec![]));
    });
}

/// `_gaps(ob, target)`: world distance to the target at each evaluated triangle's centroid and at
/// points lerped towards its corners (where flat triangles over a convex crease dip closest).
fn def_gaps(b: &mut Block) {
    b.def("_gaps", &["ob", "target"], |d| {
        d.set(
            "dg",
            name("bpy")
                .attr("context")
                .method("evaluated_depsgraph_get", vec![]),
        );
        d.set(
            "eo",
            name("ob").method("evaluated_get", vec![pos(name("dg"))]),
        );
        d.set("me", name("eo").method("to_mesh", vec![]));
        d.expr(name("me").method("calc_loop_triangles", vec![]));
        d.set(
            "tinv",
            name("target")
                .attr("matrix_world")
                .method("inverted", vec![]),
        );
        d.set(
            "tev",
            name("target").method("evaluated_get", vec![pos(name("dg"))]),
        );
        d.set("out", list(vec![]));
        d.for_(name("t"), name("me").attr("loop_triangles"), |f| {
            f.assign(
                tuple(vec![name("a"), name("b"), name("c")]),
                comp(
                    name("ob")
                        .attr("matrix_world")
                        .bin("@", name("me").attr("vertices").at(name("i")).attr("co")),
                    name("i"),
                    name("t").attr("vertices"),
                    None,
                ),
            );
            f.set("cen", name("a").add(name("b")).add(name("c")).div(int(3)));
            f.for_(
                name("p"),
                tuple(vec![
                    name("cen"),
                    name("cen").method("lerp", vec![pos(name("a")), pos(float(0.6))]),
                    name("cen").method("lerp", vec![pos(name("b")), pos(float(0.6))]),
                    name("cen").method("lerp", vec![pos(name("c")), pos(float(0.6))]),
                    name("a"),
                ]),
                |g| {
                    g.assign(
                        tuple(vec![name("ok"), name("loc"), name("_n"), name("_i")]),
                        name("tev").method(
                            "closest_point_on_mesh",
                            vec![pos(name("tinv").bin("@", name("p")))],
                        ),
                    );
                    g.if_(name("ok"), |h| {
                        h.expr(name("out").method(
                            "append",
                            vec![pos(
                                name("target")
                                    .attr("matrix_world")
                                    .bin("@", name("loc"))
                                    .sub(name("p"))
                                    .attr("length"),
                            )],
                        ));
                    });
                },
            );
        });
        d.expr(name("eo").method("to_mesh_clear", vec![]));
        d.ret(name("out"));
    });
}

/// The Blender program: place, shrinkwrap, measure, refine, report. Emits the result dict.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.import("math");
    b.import("bmesh");
    b.import_from("mathutils", &["Matrix", "Vector"]);
    def_material(&mut b);
    def_grid(&mut b);
    def_gaps(&mut b);
    helpers::object_mode(&mut b);
    b.set(
        "tgt",
        name("bpy").attr("data").attr("objects").at(s(&o.target)),
    );
    b.set(
        "tev",
        name("tgt").method(
            "evaluated_get",
            vec![pos(name("bpy")
                .attr("context")
                .method("evaluated_depsgraph_get", vec![]))],
        ),
    );
    b.set(
        "local",
        name("tgt")
            .attr("matrix_world")
            .method("inverted", vec![])
            .bin(
                "@",
                call(
                    "Vector",
                    vec![pos(list(o.at.iter().map(|v| float(*v)).collect()))],
                ),
            ),
    );
    b.assign(
        tuple(vec![name("ok"), name("loc"), name("nrm"), name("_i")]),
        name("tev").method("closest_point_on_mesh", vec![pos(name("local"))]),
    );
    b.if_(name("ok").not(), |t| {
        t.raise(call(
            "ValueError",
            vec![pos(s(&format!("no surface found on {}", o.target)))],
        ));
    });
    b.assign(
        name("loc"),
        name("tgt").attr("matrix_world").bin("@", name("loc")),
    );
    b.assign(
        name("nrm"),
        name("tgt")
            .attr("matrix_world")
            .method("to_3x3", vec![])
            .method("inverted", vec![])
            .method("transposed", vec![])
            .bin("@", name("nrm"))
            .method("normalized", vec![]),
    );
    match &o.image {
        Some(img) => b.set(
            "img",
            call(
                "bpy.data.images.load",
                vec![
                    pos(call("bpy.path.abspath", vec![pos(s(img))])),
                    kw("check_existing", boolean(true)),
                ],
            ),
        ),
        None => b.set("img", none()),
    };
    b.set("w", float(o.size));
    b.set("h", float(o.size));
    b.if_(
        name("img")
            .and(name("img").attr("size").at(int(0)))
            .and(name("img").attr("size").at(int(1))),
        |t| {
            t.assign(
                name("h"),
                float(o.size)
                    .mul(name("img").attr("size").at(int(1)))
                    .div(name("img").attr("size").at(int(0))),
            );
        },
    );
    b.set("name", s(&decal_name(o)));
    b.set(
        "me",
        name("bpy")
            .attr("data")
            .attr("meshes")
            .method("new", vec![pos(name("name"))]),
    );
    b.set("subdiv", int(o.subdiv));
    b.expr(call(
        "_grid",
        vec![
            pos(name("me")),
            pos(name("subdiv")),
            pos(name("w")),
            pos(name("h")),
        ],
    ));
    b.set(
        "ob",
        name("bpy")
            .attr("data")
            .attr("objects")
            .method("new", vec![pos(name("name")), pos(name("me"))]),
    );
    b.expr(
        name("bpy")
            .attr("context")
            .attr("scene")
            .attr("collection")
            .attr("objects")
            .method("link", vec![pos(name("ob"))]),
    );
    // orient +Z to the surface normal, spin about it, sit `offset` above the surface
    b.set(
        "rot",
        name("nrm")
            .method("to_track_quat", vec![pos(s("Z")), pos(s("Y"))])
            .method("to_matrix", vec![])
            .method("to_4x4", vec![])
            .bin(
                "@",
                call(
                    "Matrix.Rotation",
                    vec![
                        pos(call("math.radians", vec![pos(float(o.rotation))])),
                        pos(int(4)),
                        pos(s("Z")),
                    ],
                ),
            ),
    );
    b.assign(
        name("ob").attr("matrix_world"),
        call(
            "Matrix.Translation",
            vec![pos(name("loc").add(name("nrm").mul(float(o.offset))))],
        )
        .bin("@", name("rot")),
    );
    b.set(
        "sw",
        name("ob")
            .attr("modifiers")
            .method("new", vec![pos(s("Conform")), pos(s("SHRINKWRAP"))]),
    );
    b.assign(
        tuple(vec![
            name("sw").attr("target"),
            name("sw").attr("wrap_method"),
            name("sw").attr("wrap_mode"),
            name("sw").attr("offset"),
        ]),
        tuple(vec![
            name("tgt"),
            s("PROJECT"),
            s("ABOVE_SURFACE"),
            float(o.offset),
        ]),
    );
    b.assign(
        tuple(vec![
            name("sw").attr("use_project_z"),
            name("sw").attr("use_negative_direction"),
            name("sw").attr("use_positive_direction"),
        ]),
        tuple(vec![boolean(true), boolean(true), boolean(true)]),
    );
    // don't jump to far faces behind the target
    b.assign(
        name("sw").attr("project_limit"),
        call("max", vec![pos(name("w")), pos(name("h"))]),
    );
    b.expr(name("me").attr("materials").method(
        "append",
        vec![pos(call(
            "_material",
            vec![
                pos(s("M_").add(name("name"))),
                pos(name("img")),
                pos(tuple(vec![
                    float(o.color[0]),
                    float(o.color[1]),
                    float(o.color[2]),
                ])),
            ],
        ))],
    ));
    b.assign(name("ob").attr("visible_shadow"), boolean(false));
    b.assign(name("ob").attr("parent"), name("tgt"));
    b.assign(
        name("ob").attr("matrix_parent_inverse"),
        name("tgt").attr("matrix_world").method("inverted", vec![]),
    );
    b.expr(
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .method("update", vec![]),
    );

    b.set(
        "gaps",
        call("_gaps", vec![pos(name("ob")), pos(name("tgt"))]),
    );
    // flat tris dip over convex creases: refine until the gap is safe or the grid is 128
    b.while_(
        call(
            "min",
            vec![pos(name("gaps")), kw("default", float(o.offset))],
        )
        .lt(float(0.6).mul(float(o.offset)))
        .and(name("subdiv").lt(int(128))),
        |w| {
            w.aug(name("subdiv"), "*", int(2));
            w.expr(call(
                "_grid",
                vec![
                    pos(name("me")),
                    pos(name("subdiv")),
                    pos(name("w")),
                    pos(name("h")),
                ],
            ));
            w.expr(name("ob").attr("data").method("update", vec![]));
            w.expr(
                name("bpy")
                    .attr("context")
                    .attr("view_layer")
                    .method("update", vec![]),
            );
            w.assign(
                name("gaps"),
                call("_gaps", vec![pos(name("ob")), pos(name("tgt"))]),
            );
        },
    );

    b.set("res", helpers_dict(o));
    let lifts =
        name("gaps").and(call("max", vec![pos(name("gaps"))]).gt(float(o.offset).mul(float(3.0))));
    let dips =
        name("gaps").and(call("min", vec![pos(name("gaps"))]).lt(float(0.6).mul(float(o.offset))));
    b.if_else(
        lifts,
        |t| {
            t.assign(
                name("res").at(s("warning")),
                s("decal lifts off the surface (gaps > 3x offset): smaller --size, or split it"),
            );
        },
        |t| {
            t.if_(dips, |u| {
                u.assign(
                    name("res").at(s("warning")),
                    s("decal dips near the surface on sharp creases: raise --offset or move it off the edge"),
                );
            });
        },
    );
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("res").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("res"))]));
    b
}

/// The initial result dict; gap entries are measured after the grid settles.
fn helpers_dict(o: &Options) -> Expr {
    use crate::py::dict;
    dict(vec![
        (s("ok"), boolean(true)),
        (s("decal"), s(&decal_name(o))),
        (s("target"), s(&o.target)),
        (
            s("size_m"),
            list(vec![
                call("round", vec![pos(name("w")), pos(int(3))]),
                call("round", vec![pos(name("h")), pos(int(3))]),
            ]),
        ),
        (s("offset_m"), float(o.offset)),
        (s("subdiv"), name("subdiv")),
        (
            s("gap_min_m"),
            ternary(
                name("gaps"),
                call(
                    "round",
                    vec![pos(call("min", vec![pos(name("gaps"))])), pos(int(5))],
                ),
                none(),
            ),
        ),
        (
            s("gap_max_m"),
            ternary(
                name("gaps"),
                call(
                    "round",
                    vec![pos(call("max", vec![pos(name("gaps"))])), pos(int(5))],
                ),
                none(),
            ),
        ),
    ])
}

pub fn run(o: &Options) -> Result<Value> {
    blender::execute(program(o), o.blend.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    fn base() -> Options {
        Options {
            target: "Wall".into(),
            at: [0.0, -0.1, 1.5],
            image: None,
            color: [0.8, 0.8, 0.8],
            size: 0.5,
            rotation: 0.0,
            offset: 0.002,
            subdiv: 16,
            name: None,
            save: None,
            blend: None,
        }
    }

    #[test]
    fn name_defaults_from_image_stem() {
        let mut o = base();
        assert_eq!(decal_name(&o), "DC_Decal");
        o.image = Some("//decals/logo.png".into());
        assert_eq!(decal_name(&o), "DC_logo");
        o.image = Some("C:\\decals\\my.logo.png".into());
        assert_eq!(decal_name(&o), "DC_my.logo");
        o.name = Some("Sticker".into());
        assert_eq!(decal_name(&o), "Sticker");
    }

    #[test]
    fn program_places_conforms_and_reports_gap_refinement() {
        let mut o = base();
        o.save = Some("/tmp/out.blend".into());
        let src = render(&program(&o));
        assert!(src.contains("closest_point_on_mesh"));
        assert!(src.contains("'SHRINKWRAP'"));
        assert!(src.contains("'ABOVE_SURFACE'"));
        assert!(src.contains("while ("));
        assert!(src.contains("'subdiv': subdiv"));
        assert!(src.contains("res['saved'] = '/tmp/out.blend'"));
        assert!(src.contains("_emit(res)"));
    }

    #[test]
    fn image_program_loads_image_with_clip_extension() {
        let mut o = base();
        o.image = Some("//decals/logo.png".into());
        let src = render(&program(&o));
        assert!(src.contains("bpy.data.images.load(bpy.path.abspath('//decals/logo.png')"));
        assert!(src.contains("tex.extension = 'CLIP'"));
    }
}
