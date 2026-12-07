//! Retopology and UV tools: a low-poly copy at a triangle budget (`auto-retopo`), texel density
//! measurement and per-island scaling (`texel-density`), and unwrap + pack (`uv-pack`).
//!
//! Flag parsing and the method choice are native Rust; only the branch a run needs is emitted as
//! Blender-side `bpy`/`bmesh` code. The shared mesh helpers come from `helpers`.

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Arg, Block, Expr, boolean, call, comp, dict, dstar, float, int, kw, list, name, none, pos, s,
    tuple,
};

/// Triangle budget of quadriflow's voxel grid: target faces are `tris / 2` (quads).
const MIN_QUAD_FACES: i64 = 4;
/// Smallest voxel size the auto remesh will pick.
const MIN_VOXEL: f64 = 1e-4;
/// Planar dissolve angle, in degrees.
const PLANAR_ANGLE_DEG: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Method {
    Quadriflow,
    Decimate,
    Planar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum UvMethod {
    Smart,
    Seams,
    #[value(name = "min_stretch")]
    MinStretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Shape {
    #[value(name = "AABB")]
    Aabb,
    #[value(name = "CONVEX")]
    Convex,
    #[value(name = "CONCAVE")]
    Concave,
}

impl Shape {
    fn bpy_name(self) -> &'static str {
        match self {
            Shape::Aabb => "AABB",
            Shape::Convex => "CONVEX",
            Shape::Concave => "CONCAVE",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RetopoOptions {
    pub objects: Vec<String>,
    pub method: Method,
    pub tris: i64,
    /// Voxel size for quadriflow's pre-remesh; `0` derives it from the target face count.
    pub voxel: f64,
    pub symmetry: bool,
    pub save: Option<String>,
}

/// `bpy.ops.<group>.<func>(args)`.
fn op(group: &str, func: &str, args: Vec<Arg>) -> Expr {
    name("bpy").attr("ops").attr(group).method(func, args)
}

/// `_ctx(ob)`: a temp-override context with `ob` as the only selection.
fn ctx(ob: &str) -> Expr {
    call("_ctx", vec![pos(name(ob))])
}

/// `{"FINISHED"}`, the status set returned by a successful operator.
fn finished() -> Expr {
    call("set", vec![pos(list(vec![s("FINISHED")]))])
}

/// `_apply_all(ob)`: applies every modifier of `ob` in order (names snapshotted first).
fn def_apply_all(b: &mut Block) {
    b.def("_apply_all", &["ob"], |d| {
        d.for_(
            name("_n"),
            comp(
                name("m").attr("name"),
                name("m"),
                name("ob").attr("modifiers"),
                None,
            ),
            |f| {
                f.with_(ctx("ob"), None, |t| {
                    t.expr(op(
                        "object",
                        "modifier_apply",
                        vec![kw("modifier", name("_n"))],
                    ));
                });
            },
        );
    });
}

/// The shrinkwrap projection back onto `src`, used by quadriflow and decimate.
fn shrinkwrap(b: &mut Block) {
    b.set(
        "_sw",
        name("_low")
            .attr("modifiers")
            .method("new", vec![pos(s("Shrinkwrap")), pos(s("SHRINKWRAP"))]),
    );
    b.assign(name("_sw").attr("target"), name("_src"));
    b.assign(name("_sw").attr("wrap_method"), s("PROJECT"));
    b.assign(name("_sw").attr("wrap_mode"), s("ON_SURFACE"));
    b.assign(name("_sw").attr("use_negative_direction"), boolean(true));
    b.assign(name("_sw").attr("use_positive_direction"), boolean(true));
    b.expr(call("_apply_all", vec![pos(name("_low"))]));
}

/// Quadriflow: voxel remesh, then quadriflow to `_faces`. A failed voxel pass is retried on the
/// untouched source mesh before the run gives up.
fn quadriflow(f: &mut Block, o: &RetopoOptions) {
    f.set(
        "_qf",
        dict(vec![
            (s("mode"), s("FACES")),
            (s("target_faces"), name("_faces")),
            (s("use_mesh_symmetry"), boolean(o.symmetry)),
            (s("use_preserve_sharp"), boolean(true)),
            (s("seed"), int(0)),
        ]),
    );
    f.set("_orig", name("_low").attr("data").method("copy", vec![]));
    let area = call(
        "sum",
        vec![pos(comp(
            name("p").attr("area"),
            name("p"),
            name("_low").attr("data").attr("polygons"),
            None,
        ))],
    )
    .mul(call("max", vec![pos(name("_low").attr("scale"))]).pow(int(2)));
    let auto_voxel = call(
        "max",
        vec![
            pos(call(
                "math.sqrt",
                vec![pos(area.div(call(
                    "max",
                    vec![pos(name("_faces").mul(int(MIN_QUAD_FACES))), pos(int(1))],
                )))],
            )),
            pos(float(MIN_VOXEL)),
        ],
    );
    let voxel = if o.voxel > 0.0 {
        float(o.voxel)
    } else {
        auto_voxel
    };
    f.assign(name("_low").attr("data").attr("remesh_voxel_size"), voxel);
    f.with_(ctx("_low"), None, |t| {
        t.expr(op("object", "voxel_remesh", vec![]));
        t.set(
            "_res",
            op("object", "quadriflow_remesh", vec![dstar(name("_qf"))]),
        );
    });
    f.if_else(
        name("_res").ne(finished()),
        |t| {
            t.set("_remeshed", name("_low").attr("data"));
            t.assign(name("_low").attr("data"), name("_orig"));
            t.assign(name("_orig").attr("name"), name("_remeshed").attr("name"));
            t.expr(
                name("bpy")
                    .attr("data")
                    .attr("meshes")
                    .method("remove", vec![pos(name("_remeshed"))]),
            );
            t.with_(ctx("_low"), None, |u| {
                u.set(
                    "_res",
                    op("object", "quadriflow_remesh", vec![dstar(name("_qf"))]),
                );
            });
        },
        |e| {
            e.expr(
                name("bpy")
                    .attr("data")
                    .attr("meshes")
                    .method("remove", vec![pos(name("_orig"))]),
            );
        },
    );
    f.if_(name("_res").ne(finished()), |t| {
        t.raise(call(
            "RuntimeError",
            vec![pos(s(
                "quadriflow failed on voxel remesh and source (non-manifold?)",
            ))],
        ));
    });
}

/// Decimate: collapse to a triangle ratio, then shrinkwrap back onto the source.
fn decimate(f: &mut Block, o: &RetopoOptions) {
    f.set(
        "_d",
        name("_low")
            .attr("modifiers")
            .method("new", vec![pos(s("Decimate")), pos(s("DECIMATE"))]),
    );
    f.assign(name("_d").attr("decimate_type"), s("COLLAPSE"));
    f.assign(
        name("_d").attr("ratio"),
        call(
            "min",
            vec![
                pos(float(1.0)),
                pos(int(o.tris).div(call("max", vec![pos(name("_tb")), pos(int(1))]))),
            ],
        ),
    );
    f.assign(name("_d").attr("use_symmetry"), boolean(o.symmetry));
    f.assign(name("_d").attr("use_collapse_triangulate"), boolean(false));
    f.expr(call("_apply_all", vec![pos(name("_low"))]));
}

/// Planar: dissolve near-flat areas, delimited by seams, sharp edges, materials and UVs. No
/// shrinkwrap, since dissolve keeps the surface.
fn planar(f: &mut Block) {
    f.set(
        "_d",
        name("_low")
            .attr("modifiers")
            .method("new", vec![pos(s("Decimate")), pos(s("DECIMATE"))]),
    );
    f.assign(name("_d").attr("decimate_type"), s("DISSOLVE"));
    f.assign(
        name("_d").attr("angle_limit"),
        call("math.radians", vec![pos(float(PLANAR_ANGLE_DEG))]),
    );
    f.assign(
        name("_d").attr("delimit"),
        call(
            "set",
            vec![pos(list(
                ["SEAM", "SHARP", "MATERIAL", "UV"]
                    .iter()
                    .map(|v| s(v))
                    .collect(),
            ))],
        ),
    );
    f.expr(call("_apply_all", vec![pos(name("_low"))]));
}

/// Program for `auto-retopo`. Emits `{"ok", "method", "objects", "next"}` (+ `saved`).
pub fn retopo_program(o: &RetopoOptions) -> Block {
    let mut b = Block::new();
    b.import("math");
    helpers::def_mesh_tris(&mut b);
    helpers::def_ctx(&mut b);
    def_apply_all(&mut b);
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", &o.objects, &["MESH"]);
    b.set("_out", dict(vec![]));
    let faces = (o.tris.div_euclid(2)).max(MIN_QUAD_FACES);
    b.for_(name("_src"), name("_obs"), |f| {
        f.set("_low", name("_src").method("copy", vec![]));
        f.assign(
            name("_low").attr("data"),
            name("_src").attr("data").method("copy", vec![]),
        );
        f.assign(
            name("_low").attr("name"),
            name("_src").attr("name").add(s("_low")),
        );
        f.assign(
            name("_low").attr("data").attr("name"),
            name("_low").attr("name"),
        );
        f.for_(name("_c"), name("_src").attr("users_collection"), |g| {
            g.expr(
                name("_c")
                    .attr("objects")
                    .method("link", vec![pos(name("_low"))]),
            );
        });
        f.expr(call("_apply_all", vec![pos(name("_low"))]));
        f.set(
            "_before",
            call("len", vec![pos(name("_low").attr("data").attr("polygons"))]),
        );
        f.set(
            "_tb",
            call("_mesh_tris", vec![pos(name("_low")), pos(boolean(false))]),
        );
        f.set("_faces", int(faces));
        match o.method {
            Method::Quadriflow => {
                quadriflow(f, o);
                shrinkwrap(f);
            }
            Method::Decimate => {
                decimate(f, o);
                shrinkwrap(f);
            }
            Method::Planar => planar(f),
        }
        f.expr(name("_src").method("hide_set", vec![pos(boolean(true))]));
        f.assign(name("_src").attr("hide_render"), boolean(true));
        let uvs_kept = match o.method {
            Method::Quadriflow => boolean(false),
            Method::Decimate | Method::Planar => call(
                "bool",
                vec![pos(name("_low").attr("data").attr("uv_layers"))],
            ),
        };
        f.assign(
            name("_out").at(name("_src").attr("name")),
            dict(vec![
                (s("low"), name("_low").attr("name")),
                (s("faces_before"), name("_before")),
                (
                    s("faces_after"),
                    call("len", vec![pos(name("_low").attr("data").attr("polygons"))]),
                ),
                (
                    s("tris_after"),
                    call("_mesh_tris", vec![pos(name("_low")), pos(boolean(false))]),
                ),
                (s("uvs_kept"), uvs_kept),
            ]),
        );
    });
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("_out").at(s("saved")), s(path));
    }
    let method = match o.method {
        Method::Quadriflow => "quadriflow",
        Method::Decimate => "decimate",
        Method::Planar => "planar",
    };
    b.expr(call(
        "_emit",
        vec![pos(dict(vec![
            (s("ok"), boolean(true)),
            (s("method"), s(method)),
            (s("objects"), name("_out")),
            (s("next"), s(
                "check edge flow (look wireframe), unwrap (uv-pack), bake (blender-texture-baking)",
            )),
        ]))],
    ));
    b
}

pub fn run_retopo(o: &RetopoOptions, blend: Option<&Path>) -> Result<Value> {
    blender::execute(retopo_program(o), blend)
}

/// Fraction of the UV square that `margin_px` pixels occupy at `res`.
pub fn margin_fraction(margin_px: i64, res: i64) -> f64 {
    margin_px as f64 / res as f64
}

/// `sum(pts[i].x * pts[i-1].y - pts[i-1].x * pts[i].y for i in range(len(pts)))`: twice the signed
/// area of the polygon whose vertices are `pts`.
fn shoelace(pts: &str) -> Expr {
    let at = |k: Expr| name(pts).at(k);
    let prev = || name("i").sub(int(1));
    let term = at(name("i"))
        .attr("x")
        .mul(at(prev()).attr("y"))
        .sub(at(prev()).attr("x").mul(at(name("i")).attr("y")));
    call(
        "sum",
        vec![pos(comp(
            term,
            name("i"),
            call("range", vec![pos(call("len", vec![pos(name(pts))]))]),
            None,
        ))],
    )
}

fn sum_of(e: Expr) -> Expr {
    call("sum", vec![pos(e)])
}

/// Texel-density options (`texel-density`).
#[derive(Debug, Clone)]
pub struct TexelOptions {
    pub objects: Vec<String>,
    pub res: i64,
    /// Target density in px/m: every island is scaled to it, then repacked without rescaling.
    pub set: Option<f64>,
    pub margin_px: i64,
    pub save: Option<String>,
}

/// `_uv_area(f, uv)`: absolute area of a face's UV polygon.
fn def_uv_area(b: &mut Block) {
    b.def("_uv_area", &["f", "uv"], |d| {
        d.set(
            "pts",
            comp(
                name("l").at(name("uv")).attr("uv"),
                name("l"),
                name("f").attr("loops"),
                None,
            ),
        );
        d.ret(call("abs", vec![pos(shoelace("pts"))]).div(int(2)));
    });
}

/// `_islands(bm, uv)`: UV islands as lists of faces, connected through shared UV coordinates.
fn def_islands(b: &mut Block) {
    b.def("_islands", &["bm", "uv"], |d| {
        d.set("seen", call("set", vec![]));
        d.set("out", list(vec![]));
        d.for_(name("f"), name("bm").attr("faces"), |f| {
            f.if_(name("f").attr("index").in_(name("seen")), |t| {
                t.cont();
            });
            f.expr(name("seen").method("add", vec![pos(name("f").attr("index"))]));
            f.set("stack", list(vec![name("f")]));
            f.set("isl", list(vec![]));
            f.while_(name("stack"), |w| {
                w.set("cur", name("stack").method("pop", vec![]));
                w.expr(name("isl").method("append", vec![pos(name("cur"))]));
                w.for_(name("l"), name("cur").attr("loops"), |lp| {
                    lp.set("rad", name("l").attr("link_loop_radial_next"));
                    lp.set("nf", name("rad").attr("face"));
                    lp.if_(
                        name("nf")
                            .attr("index")
                            .in_(name("seen"))
                            .or(name("rad").eq(name("l"))),
                        |t| {
                            t.cont();
                        },
                    );
                    lp.set("a1", name("l").at(name("uv")).attr("uv"));
                    lp.set(
                        "a2",
                        name("l").attr("link_loop_next").at(name("uv")).attr("uv"),
                    );
                    lp.set(
                        "b1",
                        name("rad").attr("link_loop_next").at(name("uv")).attr("uv"),
                    );
                    lp.set("b2", name("rad").at(name("uv")).attr("uv"));
                    lp.if_(
                        name("a1")
                            .bin("-", name("b1"))
                            .attr("length")
                            .lt(float(1e-5))
                            .and(
                                name("a2")
                                    .bin("-", name("b2"))
                                    .attr("length")
                                    .lt(float(1e-5)),
                            ),
                        |t| {
                            t.expr(name("seen").method("add", vec![pos(name("nf").attr("index"))]));
                            t.expr(name("stack").method("append", vec![pos(name("nf"))]));
                        },
                    );
                });
            });
            f.expr(name("out").method("append", vec![pos(name("isl"))]));
        });
        d.ret(name("out"));
    });
}

/// `_measure(ob, res)`: `(mean px/m, [(px/m, face indices)])`, or `(None, None)` without a UV map.
/// Density is area-weighted: `sqrt(sum uv_area / sum world_area) * res`.
fn def_measure(b: &mut Block) {
    b.def("_measure", &["ob", "res"], |d| {
        d.set("bm", call("bmesh.new", vec![]));
        d.expr(name("bm").method("from_mesh", vec![pos(name("ob").attr("data"))]));
        d.expr(name("bm").method("transform", vec![pos(name("ob").attr("matrix_world"))]));
        d.set(
            "uv",
            name("bm")
                .attr("loops")
                .attr("layers")
                .attr("uv")
                .attr("active"),
        );
        d.if_(name("uv").identical_none(), |t| {
            t.expr(name("bm").method("free", vec![]));
            t.ret(tuple(vec![none(), none()]));
        });
        d.expr(
            name("bm")
                .attr("faces")
                .method("ensure_lookup_table", vec![]),
        );
        d.set("isl_d", list(vec![]));
        d.set("tot_w", float(0.0));
        d.set("tot_uv", float(0.0));
        d.for_(
            name("isl"),
            call("_islands", vec![pos(name("bm")), pos(name("uv"))]),
            |f| {
                f.set(
                    "wa",
                    sum_of(comp(
                        name("f").method("calc_area", vec![]),
                        name("f"),
                        name("isl"),
                        None,
                    )),
                );
                f.set(
                    "ua",
                    sum_of(comp(
                        call("_uv_area", vec![pos(name("f")), pos(name("uv"))]),
                        name("f"),
                        name("isl"),
                        None,
                    )),
                );
                f.aug(name("tot_w"), "+", name("wa"));
                f.aug(name("tot_uv"), "+", name("ua"));
                f.if_(name("wa").gt(float(1e-10)), |t| {
                    let dens =
                        call("math.sqrt", vec![pos(name("ua").div(name("wa")))]).mul(name("res"));
                    let faces = comp(name("f").attr("index"), name("f"), name("isl"), None);
                    t.expr(name("isl_d").method("append", vec![pos(tuple(vec![dens, faces]))]));
                });
            },
        );
        d.set("mean", float(0.0));
        d.if_(name("tot_w").gt(float(1e-10)), |t| {
            t.assign(
                name("mean"),
                call("math.sqrt", vec![pos(name("tot_uv").div(name("tot_w")))]).mul(name("res")),
            );
        });
        d.expr(name("bm").method("free", vec![]));
        d.ret(tuple(vec![name("mean"), name("isl_d")]));
    });
}

/// Program for `texel-density`. Emits `{"ok", "res", "objects"}` (+ `saved`).
pub fn texel_program(o: &TexelOptions) -> Block {
    let mut b = Block::new();
    b.import("math");
    b.import("bmesh");
    def_uv_area(&mut b);
    def_islands(&mut b);
    def_measure(&mut b);
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", &o.objects, &["MESH"]);
    b.set("_out", dict(vec![]));
    b.for_(name("_ob"), name("_obs"), |f| {
        f.assign(
            tuple(vec![name("_mean"), name("_isl")]),
            call("_measure", vec![pos(name("_ob")), pos(int(o.res))]),
        );
        f.if_(name("_isl").identical_none(), |t| {
            t.assign(
                name("_out").at(name("_ob").attr("name")),
                dict(vec![(s("error"), s("no UV map"))]),
            );
            t.cont();
        });
        f.set(
            "_dens",
            comp(
                name("_d"),
                tuple(vec![name("_d"), name("_fs")]),
                name("_isl"),
                None,
            )
            .or(list(vec![int(0)])),
        );
        let dens = || name("_dens");
        f.set(
            "_rec",
            dict(vec![
                (
                    s("px_per_m"),
                    call("round", vec![pos(name("_mean")), pos(int(1))]),
                ),
                (
                    s("island_min"),
                    call(
                        "round",
                        vec![pos(call("min", vec![pos(dens())])), pos(int(1))],
                    ),
                ),
                (
                    s("island_max"),
                    call(
                        "round",
                        vec![pos(call("max", vec![pos(dens())])), pos(int(1))],
                    ),
                ),
                (s("islands"), call("len", vec![pos(name("_isl"))])),
                (
                    s("spread"),
                    call(
                        "round",
                        vec![
                            pos(call("max", vec![pos(dens())]).div(call(
                                "max",
                                vec![pos(call("min", vec![pos(dens())])), pos(float(1e-6))],
                            ))),
                            pos(int(2)),
                        ],
                    ),
                ),
            ]),
        );
        if let Some(target) = o.set {
            f.set("_bm", call("bmesh.new", vec![]));
            f.expr(name("_bm").method("from_mesh", vec![pos(name("_ob").attr("data"))]));
            f.set(
                "_uv",
                name("_bm")
                    .attr("loops")
                    .attr("layers")
                    .attr("uv")
                    .attr("active"),
            );
            f.expr(
                name("_bm")
                    .attr("faces")
                    .method("ensure_lookup_table", vec![]),
            );
            f.for_(tuple(vec![name("_d"), name("_fs")]), name("_isl"), |g| {
                g.set(
                    "_k",
                    float(target).div(call("max", vec![pos(name("_d")), pos(float(1e-6))])),
                );
                g.set("_loops", list(vec![]));
                g.for_(name("_i"), name("_fs"), |h| {
                    h.for_(
                        name("_l"),
                        name("_bm").attr("faces").at(name("_i")).attr("loops"),
                        |k| {
                            k.expr(name("_loops").method("append", vec![pos(name("_l"))]));
                        },
                    );
                });
                let zero = name("_loops")
                    .at(int(0))
                    .at(name("_uv"))
                    .attr("uv")
                    .mul(int(0));
                g.set(
                    "_c",
                    call(
                        "sum",
                        vec![
                            pos(comp(
                                name("_l").at(name("_uv")).attr("uv"),
                                name("_l"),
                                name("_loops"),
                                None,
                            )),
                            pos(zero),
                        ],
                    )
                    .div(call("len", vec![pos(name("_loops"))])),
                );
                g.for_(name("_l"), name("_loops"), |h| {
                    h.assign(
                        name("_l").at(name("_uv")).attr("uv"),
                        name("_c").add(
                            name("_l")
                                .at(name("_uv"))
                                .attr("uv")
                                .bin("-", name("_c"))
                                .mul(name("_k")),
                        ),
                    );
                });
            });
            f.expr(name("_bm").method("to_mesh", vec![pos(name("_ob").attr("data"))]));
            f.expr(name("_bm").method("free", vec![]));
            f.set("_sel", list(vec![name("_ob")]));
            helpers::select_only(f, "_sel");
            f.expr(op("object", "mode_set", vec![kw("mode", s("EDIT"))]));
            f.expr(op("mesh", "select_all", vec![kw("action", s("SELECT"))]));
            f.expr(op("uv", "select_all", vec![kw("action", s("SELECT"))]));
            f.expr(op(
                "uv",
                "pack_islands",
                vec![
                    kw("scale", boolean(false)),
                    kw("rotate", boolean(true)),
                    kw("shape_method", s("AABB")),
                    kw("margin_method", s("FRACTION")),
                    kw("margin", float(margin_fraction(o.margin_px, o.res))),
                ],
            ));
            f.expr(op("object", "mode_set", vec![kw("mode", s("OBJECT"))]));
            f.assign(
                tuple(vec![name("_mean2"), name("_isl2")]),
                call("_measure", vec![pos(name("_ob")), pos(int(o.res))]),
            );
            f.set(
                "_co",
                comp(
                    name("_d").attr("uv"),
                    name("_d"),
                    name("_ob")
                        .attr("data")
                        .attr("uv_layers")
                        .attr("active")
                        .attr("data"),
                    None,
                ),
            );
            let u = || name("_u");
            let over = u()
                .attr("x")
                .gt(float(1.0001))
                .or(u().attr("y").gt(float(1.0001)))
                .or(u().attr("x").lt(float(-1e-4)))
                .or(u().attr("y").lt(float(-1e-4)));
            f.set(
                "_over",
                call("any", vec![pos(comp(over, name("_u"), name("_co"), None))]),
            );
            f.assign(
                name("_rec").at(s("after")),
                dict(vec![
                    (
                        s("px_per_m"),
                        call("round", vec![pos(name("_mean2")), pos(int(1))]),
                    ),
                    (s("fits_0_1"), name("_over").not()),
                ]),
            );
            f.if_(name("_over"), |t| {
                t.assign(
                    name("_rec").at(s("after")).at(s("hint")),
                    s("lower density, raise --res, or split into more texture sets/UDIMs"),
                );
            });
        }
        f.assign(name("_out").at(name("_ob").attr("name")), name("_rec"));
    });
    b.expr(call(
        "_emit",
        vec![pos(dict(vec![
            (s("ok"), boolean(true)),
            (s("res"), int(o.res)),
            (s("objects"), name("_out")),
        ]))],
    ));
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
    }
    b
}

pub fn run_texel(o: &TexelOptions, blend: Option<&Path>) -> Result<Value> {
    blender::execute(texel_program(o), blend)
}

/// UV-pack options (`uv-pack`).
#[derive(Debug, Clone)]
pub struct UvOptions {
    pub objects: Vec<String>,
    pub method: UvMethod,
    /// Angle limit (degrees) for smart projection and the unwrap fallback.
    pub angle: f64,
    /// Hard-edge angle (degrees) that marks seams before unwrapping; `0` or `None` skips it.
    pub seams_from_sharp: Option<f64>,
    pub res: i64,
    pub margin_px: i64,
    pub lightmap: bool,
    pub shape: Shape,
    pub save: Option<String>,
}

/// `_seams_from_sharp(ob, angle)`: marks hard edges as seams and every boundary edge; returns the
/// number of hard edges marked.
fn def_seams_from_sharp(b: &mut Block) {
    b.def("_seams_from_sharp", &["ob", "angle"], |d| {
        d.set("bm", call("bmesh.new", vec![]));
        d.expr(name("bm").method("from_mesh", vec![pos(name("ob").attr("data"))]));
        d.set("n", int(0));
        d.for_(name("e"), name("bm").attr("edges"), |f| {
            let faces = || call("len", vec![pos(name("e").attr("link_faces"))]);
            f.if_else(
                faces().eq(int(2)).and(
                    name("e")
                        .method("calc_face_angle", vec![pos(int(0))])
                        .gt(call("math.radians", vec![pos(name("angle"))])),
                ),
                |t| {
                    t.assign(name("e").attr("seam"), boolean(true));
                    t.aug(name("n"), "+", int(1));
                },
                |els| {
                    els.if_(faces().eq(int(1)), |u| {
                        u.assign(name("e").attr("seam"), boolean(true));
                    });
                },
            );
        });
        d.expr(name("bm").method("to_mesh", vec![pos(name("ob").attr("data"))]));
        d.expr(name("bm").method("free", vec![]));
        d.ret(name("n"));
    });
}

/// `_collapsed_ratio(ob)`: fraction of faces whose UV polygon has ~zero area (a failed unwrap).
fn def_collapsed_ratio(b: &mut Block) {
    b.def("_collapsed_ratio", &["ob"], |d| {
        d.set(
            "uv",
            name("ob")
                .attr("data")
                .attr("uv_layers")
                .attr("active")
                .attr("data"),
        );
        d.set("bad", int(0));
        d.for_(name("p"), name("ob").attr("data").attr("polygons"), |f| {
            f.set(
                "pts",
                comp(
                    name("uv").at(name("i")).attr("uv"),
                    name("i"),
                    name("p").attr("loop_indices"),
                    None,
                ),
            );
            f.set("a", shoelace("pts"));
            f.aug(
                name("bad"),
                "+",
                call("abs", vec![pos(name("a"))]).lt(float(1e-10)),
            );
        });
        d.ret(name("bad").div(call(
            "max",
            vec![
                pos(call(
                    "len",
                    vec![pos(name("ob").attr("data").attr("polygons"))],
                )),
                pos(int(1)),
            ],
        )));
    });
}

/// `bpy.ops.uv.smart_project` with the run's angle and margin.
fn smart_project(o: &UvOptions, margin: f64) -> Expr {
    op(
        "uv",
        "smart_project",
        vec![
            kw(
                "angle_limit",
                call("math.radians", vec![pos(float(o.angle))]),
            ),
            kw("island_margin", float(margin)),
            kw("area_weight", float(0.0)),
            kw("correct_aspect", boolean(true)),
            kw("scale_to_bounds", boolean(false)),
        ],
    )
}

/// Program for `uv-pack`. Emits `{"ok", "method", "margin_fraction", "objects", "warnings"}`.
pub fn uv_program(o: &UvOptions) -> Block {
    let mut b = Block::new();
    b.import("math");
    b.import("bmesh");
    def_seams_from_sharp(&mut b);
    def_collapsed_ratio(&mut b);
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", &o.objects, &["MESH"]);
    let margin = margin_fraction(o.margin_px, o.res);
    let mode = match o.method {
        UvMethod::Smart => "smart",
        UvMethod::Seams => "seams",
        UvMethod::MinStretch => "min_stretch",
    };
    b.set("_rep", dict(vec![]));
    b.set("_warn", list(vec![]));
    if let Some(angle) = o.seams_from_sharp.filter(|a| *a != 0.0) {
        b.for_(name("_ob"), name("_obs"), |f| {
            f.assign(
                name("_rep")
                    .method(
                        "setdefault",
                        vec![pos(name("_ob").attr("name")), pos(dict(vec![]))],
                    )
                    .at(s("seams_marked")),
                call(
                    "_seams_from_sharp",
                    vec![pos(name("_ob")), pos(float(angle))],
                ),
            );
        });
    }
    b.for_(name("_ob"), name("_obs"), |f| {
        f.if_(name("_ob").attr("data").attr("uv_layers").not(), |t| {
            t.expr(
                name("_ob")
                    .attr("data")
                    .attr("uv_layers")
                    .method("new", vec![kw("name", s("UVMap"))]),
            );
        });
    });
    if o.method != UvMethod::Smart {
        b.set(
            "_unseamed",
            comp(
                name("ob").attr("name"),
                name("ob"),
                name("_obs"),
                Some(
                    call(
                        "any",
                        vec![pos(comp(
                            name("e").attr("use_seam"),
                            name("e"),
                            name("ob").attr("data").attr("edges"),
                            None,
                        ))],
                    )
                    .not(),
                ),
            ),
        );
        b.if_(name("_unseamed"), |t| {
            t.expr(name("_warn").method(
                "append",
                vec![pos(
                s("no seams marked on ")
                    .add(call("str", vec![pos(name("_unseamed").slice(None, Some(int(10))))]))
                    .add(s(&format!(
                        ": {mode} unwraps each mesh piece as one island (stretched or collapsed); \
                         mark seams, pass --seams-from-sharp, or use smart"
                    ))),
            )],
            ));
        });
    }
    helpers::select_only(&mut b, "_obs");
    b.expr(op("object", "mode_set", vec![kw("mode", s("EDIT"))]));
    b.expr(op("mesh", "select_all", vec![kw("action", s("SELECT"))]));
    match o.method {
        UvMethod::Smart => {
            b.expr(smart_project(o, margin));
        }
        UvMethod::Seams | UvMethod::MinStretch => {
            let unwrap = if o.method == UvMethod::MinStretch {
                "MINIMUM_STRETCH"
            } else {
                "ANGLE_BASED"
            };
            b.expr(op(
                "uv",
                "unwrap",
                vec![
                    kw("method", s(unwrap)),
                    kw("fill_holes", boolean(true)),
                    kw("correct_aspect", boolean(true)),
                    kw("margin_method", s("FRACTION")),
                    kw("margin", float(margin)),
                ],
            ));
            b.expr(op("object", "mode_set", vec![kw("mode", s("OBJECT"))]));
            b.set(
                "_bad",
                comp(
                    name("ob").attr("name"),
                    name("ob"),
                    name("_obs"),
                    Some(call("_collapsed_ratio", vec![pos(name("ob"))]).gt(float(0.2))),
                ),
            );
            b.expr(op("object", "mode_set", vec![kw("mode", s("EDIT"))]));
            b.if_(name("_bad"), |t| {
                t.expr(smart_project(o, margin));
                t.for_(name("_n"), name("_bad"), |g| {
                    g.assign(
                        name("_rep")
                            .method("setdefault", vec![pos(name("_n")), pos(dict(vec![]))])
                            .at(s("fallback")),
                        s("smart (unwrap collapsed: add seams for control)"),
                    );
                });
            });
        }
    }
    b.expr(op("uv", "select_all", vec![kw("action", s("SELECT"))]));
    b.expr(op("uv", "average_islands_scale", vec![]));
    b.expr(op(
        "uv",
        "pack_islands",
        vec![
            kw("rotate", boolean(true)),
            kw("rotate_method", s("ANY")),
            kw("scale", boolean(true)),
            kw("shape_method", s(o.shape.bpy_name())),
            kw("margin_method", s("FRACTION")),
            kw("margin", float(margin)),
        ],
    ));
    b.expr(op("object", "mode_set", vec![kw("mode", s("OBJECT"))]));
    if o.lightmap {
        b.for_(name("_ob"), name("_obs"), |f| {
            f.set("_uvs", name("_ob").attr("data").attr("uv_layers"));
            f.set(
                "_lm",
                name("_uvs")
                    .method("get", vec![pos(s("UVMap_Lightmap"))])
                    .or(name("_uvs").method("new", vec![kw("name", s("UVMap_Lightmap"))])),
            );
            f.assign(name("_uvs").attr("active"), name("_lm"));
        });
        b.expr(op("object", "mode_set", vec![kw("mode", s("EDIT"))]));
        b.expr(op("mesh", "select_all", vec![kw("action", s("SELECT"))]));
        b.expr(op(
            "uv",
            "lightmap_pack",
            vec![
                kw("PREF_CONTEXT", s("ALL_FACES")),
                kw("PREF_PACK_IN_ONE", boolean(false)),
                kw(
                    "PREF_MARGIN_DIV",
                    float((o.margin_px as f64 / 4.0).max(0.05)),
                ),
            ],
        ));
        b.expr(op("object", "mode_set", vec![kw("mode", s("OBJECT"))]));
        b.for_(name("_ob"), name("_obs"), |f| {
            f.assign(
                name("_ob").attr("data").attr("uv_layers").attr("active"),
                name("_ob").attr("data").attr("uv_layers").at(int(0)),
            );
        });
    }
    b.for_(name("_ob"), name("_obs"), |f| {
        f.assign(
            name("_rep")
                .method(
                    "setdefault",
                    vec![pos(name("_ob").attr("name")), pos(dict(vec![]))],
                )
                .at(s("uv_maps")),
            comp(
                name("u").attr("name"),
                name("u"),
                name("_ob").attr("data").attr("uv_layers"),
                None,
            ),
        );
    });
    b.expr(call(
        "_emit",
        vec![pos(dict(vec![
            (s("ok"), boolean(true)),
            (s("method"), s(mode)),
            (
                s("margin_fraction"),
                call("round", vec![pos(float(margin)), pos(int(5))]),
            ),
            (s("objects"), name("_rep")),
            (s("warnings"), name("_warn")),
        ]))],
    ));
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
    }
    b
}

pub fn run_uv(o: &UvOptions, blend: Option<&Path>) -> Result<Value> {
    blender::execute(uv_program(o), blend)
}

#[cfg(test)]
mod texel_uv_tests {
    use super::*;
    use crate::py::render;

    #[test]
    fn texel_without_set_never_repacks() {
        let o = TexelOptions {
            objects: vec![],
            res: 2048,
            set: None,
            margin_px: 8,
            save: None,
        };
        let src = render(&texel_program(&o));
        assert!(!src.contains("pack_islands"));
        assert!(src.contains("'px_per_m'"));
    }

    #[test]
    fn texel_set_scales_then_repacks_without_rescale() {
        let o = TexelOptions {
            objects: vec![],
            res: 2048,
            set: Some(512.0),
            margin_px: 8,
            save: None,
        };
        let src = render(&texel_program(&o));
        assert!(src.contains("'pack_islands'") || src.contains("pack_islands"));
        assert!(src.contains("scale=False"));
    }

    #[test]
    fn uv_seams_branch_unwraps_and_warns_on_unseamed() {
        let o = UvOptions {
            objects: vec![],
            method: UvMethod::Seams,
            angle: 66.0,
            seams_from_sharp: None,
            res: 2048,
            margin_px: 8,
            lightmap: false,
            shape: Shape::Aabb,
            save: None,
        };
        let src = render(&uv_program(&o));
        assert!(src.contains("ANGLE_BASED"));
        assert!(src.contains("_unseamed"));
        assert!(!src.contains("smart_project") || src.contains("_bad"));
    }

    #[test]
    fn uv_smart_has_no_unwrap_and_no_seam_warning() {
        let o = UvOptions {
            objects: vec![],
            method: UvMethod::Smart,
            angle: 66.0,
            seams_from_sharp: Some(0.0),
            res: 2048,
            margin_px: 8,
            lightmap: false,
            shape: Shape::Concave,
            save: None,
        };
        let src = render(&uv_program(&o));
        assert!(!src.contains("unwrap"));
        assert!(!src.contains("_unseamed"));
        assert!(!src.contains("seams_marked"));
        assert!(src.contains("'CONCAVE'"));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    #[test]
    fn margin_is_pixels_over_resolution() {
        assert!((margin_fraction(8, 2048) - 8.0 / 2048.0).abs() < 1e-12);
    }

    #[test]
    fn decimate_program_emits_no_quadriflow_branch() {
        let o = RetopoOptions {
            objects: vec![],
            method: Method::Decimate,
            tris: 1000,
            voxel: 0.0,
            symmetry: false,
            save: None,
        };
        let src = render(&retopo_program(&o));
        assert!(src.contains("'DECIMATE'"));
        assert!(!src.contains("quadriflow_remesh"));
    }
}
