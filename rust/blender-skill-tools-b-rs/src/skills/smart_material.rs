//! Reversible "smart material" layers on existing Principled materials (port of
//! `blender-texturing/scripts/smart_material.py`): edge wear (paint chipped to an under-material),
//! cavity grime, top dust, rust and roughness breakup, driven by curvature. Curvature is either a
//! `TX_Curvature` point attribute computed in the program (KDTree neighbourhood elevation) or a
//! baked map. One `TX_Layers` group node is inserted in front of each Principled BSDF's Base
//! Color, Roughness and Metallic; `remove` restores the originals. Rust validates options and
//! builds the Blender program; Blender applies the node edits.

use std::path::PathBuf;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers::{self, select_objects};
use crate::py::{
    Block, Expr, Stmt, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s,
    ternary, tuple,
};

const GROUP: &str = "TX_Layers";
const TAG: &str = "TX_";
const KEY: &str = "tx_layers";
const ATTR: &str = "TX_Curvature";
const WRAPPED: [&str; 3] = ["Base Color", "Roughness", "Metallic"];

#[derive(Debug, Clone)]
pub struct Options {
    /// Object names; empty = selected objects, else all visible ones.
    pub objects: Vec<String>,
    pub wear: f64,
    pub grime: f64,
    pub dust: f64,
    pub rust: f64,
    pub breakup: f64,
    /// Mask pattern scale in metres.
    pub scale: f64,
    /// Curvature band width in metres (point-attribute path).
    pub edge_width: f64,
    pub gain: f64,
    /// Linear-ready sRGB 0-1 values, converted with [`srgb_to_linear`].
    pub under_color: [f64; 3],
    pub under_metallic: f64,
    pub under_roughness: f64,
    pub grime_color: [f64; 3],
    pub dust_color: [f64; 3],
    /// Baked curvature image (replaces the computed `TX_Curvature` attribute).
    pub curvature_map: Option<String>,
    /// Baked ambient-occlusion image for the grime mask.
    pub ao_map: Option<String>,
    /// UV map for the mask images (default: active).
    pub uv: Option<String>,
    /// Restore the original inputs and drop the layer nodes.
    pub remove: bool,
    pub save: Option<String>,
    pub blend: Option<PathBuf>,
}

/// `_lin(c)`: sRGB 0-1 to Blender's linear RGBA colour socket value.
pub fn srgb_to_linear(c: [f64; 3]) -> [f64; 4] {
    let lin = |x: f64| {
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    [lin(c[0]), lin(c[1]), lin(c[2]), 1.0]
}

/// Node-graph helpers mirroring the Python `_G` class. Each takes the group tree `ng` implicitly
/// and returns a socket-valued expression, so nested calls build the graph in the same order.
fn math(op: &str, a: Expr, b: Expr) -> Expr {
    call(
        "_math",
        vec![
            pos(name("ng")),
            pos(s(op)),
            pos(a),
            pos(b),
            pos(none()),
            pos(boolean(false)),
        ],
    )
}

fn math3(op: &str, a: Expr, b: Expr, c: Expr) -> Expr {
    call(
        "_math",
        vec![
            pos(name("ng")),
            pos(s(op)),
            pos(a),
            pos(b),
            pos(c),
            pos(boolean(false)),
        ],
    )
}

fn math_clamped(op: &str, a: Expr, b: Expr) -> Expr {
    call(
        "_math",
        vec![
            pos(name("ng")),
            pos(s(op)),
            pos(a),
            pos(b),
            pos(none()),
            pos(boolean(true)),
        ],
    )
}

/// `_mrange(v, a, b)`: clamped map onto 0..1.
fn mrange(v: Expr, a: Expr, b: Expr) -> Expr {
    call(
        "_mrange",
        vec![
            pos(name("ng")),
            pos(v),
            pos(a),
            pos(b),
            pos(float(0.0)),
            pos(float(1.0)),
        ],
    )
}

fn mix(kind: &str, fac: Expr, a: Expr, b: Expr) -> Expr {
    call(
        "_mix",
        vec![pos(name("ng")), pos(s(kind)), pos(fac), pos(a), pos(b)],
    )
}

fn noise(vec: Expr, scale: Expr, detail: f64, rough: f64) -> Expr {
    call(
        "_noise",
        vec![
            pos(name("ng")),
            pos(vec),
            pos(scale),
            pos(float(detail)),
            pos(float(rough)),
        ],
    )
}

fn rgba(c: [f64; 4]) -> Expr {
    tuple(c.iter().map(|v| float(*v)).collect())
}

/// `_set`, `_math`, `_mrange`, `_mix`, `_noise`: the node-building helpers, as in the Python `_G`.
fn def_node_helpers(b: &mut Block) {
    b.def("_set", &["nt", "sock", "v"], |d| {
        d.if_else(
            call(
                "isinstance",
                vec![
                    pos(name("v")),
                    pos(name("bpy").attr("types").attr("NodeSocket")),
                ],
            ),
            |t| {
                t.expr(
                    name("nt")
                        .attr("links")
                        .method("new", vec![pos(name("v")), pos(name("sock"))]),
                );
            },
            |e| {
                e.if_(name("v").is_not_none(), |u| {
                    u.assign(name("sock").attr("default_value"), name("v"));
                });
            },
        );
    });
    b.def("_math", &["nt", "op", "a", "b", "c", "clamp"], |d| {
        d.set(
            "m",
            name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeMath"))]),
        );
        d.assign(name("m").attr("operation"), name("op"));
        d.assign(name("m").attr("use_clamp"), name("clamp"));
        d.for_(
            tuple(vec![name("i"), name("v")]),
            call(
                "enumerate",
                vec![pos(tuple(vec![name("a"), name("b"), name("c")]))],
            ),
            |l| {
                l.expr(call(
                    "_set",
                    vec![
                        pos(name("nt")),
                        pos(name("m").attr("inputs").at(name("i"))),
                        pos(name("v")),
                    ],
                ));
            },
        );
        d.ret(name("m").attr("outputs").at(int(0)));
    });
    b.def("_mrange", &["nt", "v", "a", "b", "lo", "hi"], |d| {
        d.set(
            "m",
            name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeMapRange"))]),
        );
        d.assign(name("m").attr("clamp"), boolean(true));
        d.for_(
            tuple(vec![name("i"), name("x")]),
            call(
                "enumerate",
                vec![pos(tuple(vec![
                    name("v"),
                    name("a"),
                    name("b"),
                    name("lo"),
                    name("hi"),
                ]))],
            ),
            |l| {
                l.expr(call(
                    "_set",
                    vec![
                        pos(name("nt")),
                        pos(name("m").attr("inputs").at(name("i"))),
                        pos(name("x")),
                    ],
                ));
            },
        );
        d.ret(name("m").attr("outputs").at(int(0)));
    });
    b.def("_mix", &["nt", "kind", "fac", "a", "b"], |d| {
        d.set(
            "m",
            name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeMix"))]),
        );
        d.assign(name("m").attr("data_type"), name("kind"));
        // FLOAT: A/B at 2/3, result 0. RGBA: A/B at 6/7, result 2.
        d.set("is_float", name("kind").eq(s("FLOAT")));
        d.set("ia", ternary(name("is_float"), int(2), int(6)));
        d.set("ib", ternary(name("is_float"), int(3), int(7)));
        d.set("io", ternary(name("is_float"), int(0), int(2)));
        d.expr(call(
            "_set",
            vec![
                pos(name("nt")),
                pos(name("m").attr("inputs").at(int(0))),
                pos(name("fac")),
            ],
        ));
        d.expr(call(
            "_set",
            vec![
                pos(name("nt")),
                pos(name("m").attr("inputs").at(name("ia"))),
                pos(name("a")),
            ],
        ));
        d.expr(call(
            "_set",
            vec![
                pos(name("nt")),
                pos(name("m").attr("inputs").at(name("ib"))),
                pos(name("b")),
            ],
        ));
        d.ret(name("m").attr("outputs").at(name("io")));
    });
    b.def("_noise", &["nt", "vec", "scale", "detail", "rough"], |d| {
        d.set(
            "n",
            name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeTexNoise"))]),
        );
        d.expr(call(
            "_set",
            vec![
                pos(name("nt")),
                pos(name("n").attr("inputs").at(s("Vector"))),
                pos(name("vec")),
            ],
        ));
        d.expr(call(
            "_set",
            vec![
                pos(name("nt")),
                pos(name("n").attr("inputs").at(s("Scale"))),
                pos(name("scale")),
            ],
        ));
        d.assign(
            name("n")
                .attr("inputs")
                .at(s("Detail"))
                .attr("default_value"),
            name("detail"),
        );
        d.assign(
            name("n")
                .attr("inputs")
                .at(s("Roughness"))
                .attr("default_value"),
            name("rough"),
        );
        d.ret(name("n").attr("outputs").at(s("Factor")));
    });
}

/// Group sockets: (name, kind, default). Colours are linear RGBA.
enum Dv {
    F(f64),
    C([f64; 4]),
}

const INPUTS: [(&str, &str, Dv); 16] = [
    ("Base Color", "Color", Dv::C([0.8, 0.8, 0.8, 1.0])),
    ("Roughness", "Float", Dv::F(0.5)),
    ("Metallic", "Float", Dv::F(0.0)),
    ("Curvature", "Float", Dv::F(0.5)),
    ("AO", "Float", Dv::F(1.0)),
    ("Wear", "Float", Dv::F(0.0)),
    ("Grime", "Float", Dv::F(0.0)),
    ("Dust", "Float", Dv::F(0.0)),
    ("Rust", "Float", Dv::F(0.0)),
    ("Breakup", "Float", Dv::F(0.3)),
    ("Scale", "Float", Dv::F(0.1)),
    ("Under Color", "Color", Dv::C([0.27, 0.28, 0.29, 1.0])),
    ("Under Metallic", "Float", Dv::F(1.0)),
    ("Under Roughness", "Float", Dv::F(0.35)),
    ("Grime Color", "Color", Dv::C([0.04, 0.03, 0.02, 1.0])),
    ("Dust Color", "Color", Dv::C([0.45, 0.4, 0.33, 1.0])),
];

const OUTPUTS: [(&str, &str); 4] = [
    ("Base Color", "Color"),
    ("Roughness", "Float"),
    ("Metallic", "Float"),
    ("Wear Mask", "Float"),
];

/// A node created on the group tree: `ng.nodes.new(kind)`.
fn node(kind: &str) -> Expr {
    name("ng").attr("nodes").method("new", vec![pos(s(kind))])
}

/// `ng.links.new(a, b)` as a statement.
fn link(b: &mut Block, a: Expr, to: Expr) {
    b.expr(
        name("ng")
            .attr("links")
            .method("new", vec![pos(a), pos(to)]),
    );
}

/// `_build_group()`: the TX_Layers node group, rebuilt from scratch on every run.
fn def_build_group(b: &mut Block) {
    b.def("_build_group", &[], |d| {
        d.set(
            "ng",
            name("bpy")
                .attr("data")
                .attr("node_groups")
                .method("get", vec![pos(s(GROUP))])
                .or(name("bpy")
                    .attr("data")
                    .attr("node_groups")
                    .method("new", vec![pos(s(GROUP)), pos(s("ShaderNodeTree"))])),
        );
        d.expr(name("ng").attr("nodes").method("clear", vec![]));
        d.expr(name("ng").attr("interface").method("clear", vec![]));
        for (nm, kind, dv) in INPUTS.iter() {
            d.set(
                "sk",
                name("ng").attr("interface").method(
                    "new_socket",
                    vec![
                        pos(s(nm)),
                        crate::py::kw("in_out", s("INPUT")),
                        crate::py::kw("socket_type", s(&format!("NodeSocket{kind}"))),
                    ],
                ),
            );
            let value = match dv {
                Dv::F(v) => float(*v),
                Dv::C(c) => rgba(*c),
            };
            d.assign(name("sk").attr("default_value"), value);
        }
        for (nm, kind) in OUTPUTS.iter() {
            d.expr(name("ng").attr("interface").method(
                "new_socket",
                vec![
                    pos(s(nm)),
                    crate::py::kw("in_out", s("OUTPUT")),
                    crate::py::kw("socket_type", s(&format!("NodeSocket{kind}"))),
                ],
            ));
        }
        d.set("gi", node("NodeGroupInput"));
        d.set("go", node("NodeGroupOutput"));
        d.set("I", name("gi").attr("outputs"));
        // object space: masks stick to the asset
        d.set(
            "obj",
            node("ShaderNodeTexCoord").attr("outputs").at(s("Object")),
        );
        d.set("inv", math("DIVIDE", float(1.0), name("I").at(s("Scale"))));
        d.set("up", node("ShaderNodeSeparateXYZ"));
        link(
            d,
            node("ShaderNodeNewGeometry")
                .attr("outputs")
                .at(s("Normal")),
            name("up").attr("inputs").at(int(0)),
        );
        let i = |k: &str| name("I").at(s(k));
        d.set("convex", mrange(i("Curvature"), float(0.5), float(1.0)));
        d.set("concave", mrange(i("Curvature"), float(0.5), float(0.0)));
        // edge wear: convexity above 1 - Wear, noise breaks the line into chips
        d.set(
            "chips",
            math(
                "SUBTRACT",
                noise(
                    name("obj"),
                    math("MULTIPLY", name("inv"), float(2.0)),
                    8.0,
                    0.7,
                ),
                float(0.5),
            ),
        );
        d.set("w_thr", math("SUBTRACT", float(1.0), i("Wear")));
        d.set(
            "wear",
            mrange(
                math3("MULTIPLY_ADD", name("chips"), float(1.2), name("convex")),
                name("w_thr"),
                math("ADD", name("w_thr"), float(0.08)),
            ),
        );
        d.set(
            "wear",
            math(
                "MULTIPLY",
                name("wear"),
                math("GREATER_THAN", i("Wear"), float(0.0)),
            ),
        );
        // grime: cavities + (1 - AO), blotchy
        d.set(
            "cav",
            math(
                "MAXIMUM",
                name("concave"),
                math("SUBTRACT", float(1.0), i("AO")),
            ),
        );
        d.set("blot", noise(name("obj"), name("inv"), 4.0, 0.55));
        d.set("g_thr", math("SUBTRACT", float(1.0), i("Grime")));
        d.set(
            "grime",
            mrange(
                math3(
                    "MULTIPLY_ADD",
                    math("SUBTRACT", name("blot"), float(0.5)),
                    float(0.8),
                    name("cav"),
                ),
                name("g_thr"),
                math("ADD", name("g_thr"), float(0.2)),
            ),
        );
        d.set(
            "grime",
            math(
                "MULTIPLY",
                name("grime"),
                math("GREATER_THAN", i("Grime"), float(0.0)),
            ),
        );
        // dust: up-facing, in noisy patches whose coverage grows with Dust
        d.set("d_thr", math("SUBTRACT", float(1.0), i("Dust")));
        d.set(
            "patches",
            mrange(
                noise(
                    name("obj"),
                    math("MULTIPLY", name("inv"), float(0.5)),
                    5.0,
                    0.6,
                ),
                math("MULTIPLY", name("d_thr"), float(0.75)),
                math(
                    "ADD",
                    math("MULTIPLY", name("d_thr"), float(0.75)),
                    float(0.15),
                ),
            ),
        );
        d.set(
            "dust",
            math(
                "MULTIPLY",
                mrange(
                    name("up").attr("outputs").at(s("Z")),
                    float(0.45),
                    float(0.85),
                ),
                name("patches"),
            ),
        );
        d.set(
            "dust",
            math(
                "MULTIPLY",
                name("dust"),
                math("GREATER_THAN", i("Dust"), float(0.0)),
            ),
        );
        // rust: blotches seeded in cavities and on worn edges
        d.set(
            "r_n",
            noise(
                name("obj"),
                math("MULTIPLY", name("inv"), float(0.7)),
                6.0,
                0.65,
            ),
        );
        d.set(
            "r_seed",
            math(
                "ADD",
                math("MAXIMUM", name("concave"), name("wear")),
                name("r_n"),
            ),
        );
        d.set(
            "r_thr",
            math3("MULTIPLY_ADD", i("Rust"), float(-0.9), float(1.45)),
        );
        d.set(
            "rust",
            mrange(
                name("r_seed"),
                name("r_thr"),
                math("ADD", name("r_thr"), float(0.12)),
            ),
        );
        d.set(
            "rust",
            math(
                "MULTIPLY",
                name("rust"),
                math("GREATER_THAN", i("Rust"), float(0.0)),
            ),
        );
        d.set(
            "rust_col",
            mix(
                "RGBA",
                noise(
                    name("obj"),
                    math("MULTIPLY", name("inv"), float(6.0)),
                    4.0,
                    0.6,
                ),
                rgba([0.12, 0.03, 0.01, 1.0]),
                rgba([0.3, 0.1, 0.03, 1.0]),
            ),
        );
        // roughness breakup: +-25% fine variation
        d.set(
            "br",
            math3(
                "MULTIPLY_ADD",
                math(
                    "SUBTRACT",
                    noise(
                        name("obj"),
                        math("MULTIPLY", name("inv"), float(4.0)),
                        6.0,
                        0.6,
                    ),
                    float(0.5),
                ),
                math("MULTIPLY", i("Breakup"), float(0.5)),
                float(1.0),
            ),
        );
        // stack: base -> wear (reveals under-material) -> rust -> grime -> dust
        d.set(
            "col",
            mix("RGBA", name("wear"), i("Base Color"), i("Under Color")),
        );
        d.set(
            "rough",
            mix("FLOAT", name("wear"), i("Roughness"), i("Under Roughness")),
        );
        d.set(
            "metal",
            mix("FLOAT", name("wear"), i("Metallic"), i("Under Metallic")),
        );
        d.set(
            "col",
            mix("RGBA", name("rust"), name("col"), name("rust_col")),
        );
        d.set(
            "rough",
            mix("FLOAT", name("rust"), name("rough"), float(0.85)),
        );
        d.set(
            "metal",
            mix("FLOAT", name("rust"), name("metal"), float(0.0)),
        );
        d.set(
            "col",
            mix(
                "RGBA",
                math("MULTIPLY", name("grime"), float(0.85)),
                name("col"),
                i("Grime Color"),
            ),
        );
        d.set(
            "rough",
            mix(
                "FLOAT",
                name("grime"),
                name("rough"),
                math("MAXIMUM", name("rough"), float(0.7)),
            ),
        );
        d.set(
            "metal",
            mix("FLOAT", name("grime"), name("metal"), float(0.0)),
        );
        d.set(
            "col",
            mix("RGBA", name("dust"), name("col"), i("Dust Color")),
        );
        d.set(
            "rough",
            mix("FLOAT", name("dust"), name("rough"), float(0.9)),
        );
        d.set(
            "metal",
            mix("FLOAT", name("dust"), name("metal"), float(0.0)),
        );
        let go_in = |k: &str| name("go").attr("inputs").at(s(k));
        link(d, name("col"), go_in("Base Color"));
        link(
            d,
            math_clamped("MULTIPLY", name("rough"), name("br")),
            go_in("Roughness"),
        );
        link(d, name("metal"), go_in("Metallic"));
        link(d, name("wear"), go_in("Wear Mask"));
        d.ret(name("ng"));
    });
}

/// Slice `lo:hi` (either bound optional), for `x[a:b, c]` index tuples.
fn sl(lo: Option<i64>, hi: Option<i64>) -> Expr {
    Expr::Slice(lo.map(|v| Box::new(int(v))), hi.map(|v| Box::new(int(v))))
}

/// `curvature_attribute(ob, width, gain)`: writes the `TX_Curvature` point attribute and returns
/// `(c, edge)`. Mean elevation of the neighbours within `width` below/above the vertex tangent
/// plane (1-ring fallback below 3 neighbours); `edge` is the median edge length in world metres.
fn def_curvature(b: &mut Block) {
    b.def("curvature_attribute", &["ob", "width", "gain"], |d| {
        d.set("me", name("ob").attr("data"));
        d.set("n", call("len", vec![pos(name("me").attr("vertices"))]));
        d.set(
            "co",
            call(
                "np.empty",
                vec![pos(name("n").mul(int(3))), pos(name("np.float32"))],
            ),
        );
        d.expr(
            name("me")
                .attr("vertices")
                .method("foreach_get", vec![pos(s("co")), pos(name("co"))]),
        );
        d.set(
            "mw",
            call(
                "np.array",
                vec![
                    pos(name("ob").attr("matrix_world")),
                    pos(name("np.float32")),
                ],
            ),
        );
        let rot3 = || name("mw").at(tuple(vec![sl(None, Some(3)), sl(None, Some(3))]));
        d.set(
            "co",
            name("co")
                .method("reshape", vec![pos(name("n")), pos(int(3))])
                .bin("@", rot3().attr("T"))
                .add(name("mw").at(tuple(vec![sl(None, Some(3)), int(3)]))),
        );
        d.set(
            "nr",
            call(
                "np.empty",
                vec![pos(name("n").mul(int(3))), pos(name("np.float32"))],
            ),
        );
        d.expr(
            name("me")
                .attr("vertex_normals")
                .method("foreach_get", vec![pos(s("vector")), pos(name("nr"))]),
        );
        d.set(
            "nr",
            name("nr")
                .method("reshape", vec![pos(name("n")), pos(int(3))])
                .bin("@", call("np.linalg.inv", vec![pos(rot3())])),
        );
        d.aug(
            name("nr"),
            "/",
            call(
                "np.maximum",
                vec![
                    pos(call(
                        "np.linalg.norm",
                        vec![pos(name("nr")), kw("axis", int(1))],
                    )),
                    pos(float(1e-9)),
                ],
            )
            .at(tuple(vec![sl(None, None), none()])),
        );
        d.set(
            "ed",
            call(
                "np.empty",
                vec![
                    pos(call("len", vec![pos(name("me").attr("edges"))]).mul(int(2))),
                    pos(name("np.int32")),
                ],
            ),
        );
        d.expr(
            name("me")
                .attr("edges")
                .method("foreach_get", vec![pos(s("vertices")), pos(name("ed"))]),
        );
        // ed[0::2], ed[1::2] as the (a, b) rows of ed.reshape(-1, 2)
        d.set(
            "ea",
            name("ed").method("reshape", vec![pos(int(-1)), pos(int(2))]),
        );
        d.set(
            "ring",
            comp(
                list(vec![]),
                name("_"),
                call("range", vec![pos(name("n"))]),
                None,
            ),
        );
        d.for_(
            tuple(vec![name("a"), name("b")]),
            name("ea").method("tolist", vec![]),
            |l| {
                l.expr(
                    name("ring")
                        .at(name("a"))
                        .method("append", vec![pos(name("b"))]),
                );
                l.expr(
                    name("ring")
                        .at(name("b"))
                        .method("append", vec![pos(name("a"))]),
                );
            },
        );
        d.set("kd", call("KDTree", vec![pos(name("n"))]));
        d.for_(
            tuple(vec![name("i"), name("p")]),
            call("enumerate", vec![pos(name("co").method("tolist", vec![]))]),
            |l| {
                l.expr(name("kd").method("insert", vec![pos(name("p")), pos(name("i"))]));
            },
        );
        d.expr(name("kd").method("balance", vec![]));
        d.set("c", call("np.zeros", vec![pos(name("n"))]));
        d.for_(name("i"), call("range", vec![pos(name("n"))]), |l| {
            l.set(
                "idx",
                comp(
                    name("j"),
                    tuple(vec![name("_"), name("j"), name("_")]),
                    name("kd").method(
                        "find_range",
                        vec![pos(name("co").at(name("i"))), pos(name("width"))],
                    ),
                    Some(name("j").ne(name("i"))),
                ),
            );
            l.if_(call("len", vec![pos(name("idx"))]).lt(int(3)), |t| {
                t.assign(name("idx"), name("ring").at(name("i")));
            });
            l.if_(name("idx").not(), |t| {
                t.cont();
            });
            l.set(
                "d",
                name("co").at(name("idx")).sub(name("co").at(name("i"))),
            );
            l.set(
                "ln",
                call(
                    "np.maximum",
                    vec![
                        pos(call(
                            "np.linalg.norm",
                            vec![pos(name("d")), kw("axis", int(1))],
                        )),
                        pos(float(1e-9)),
                    ],
                ),
            );
            l.assign(
                name("c").at(name("i")),
                name("d")
                    .bin("@", name("nr").at(name("i")))
                    .div(name("ln"))
                    .method("mean", vec![])
                    .neg(),
            );
        });
        d.set(
            "c",
            call(
                "np.clip",
                vec![
                    pos(float(0.5).add(name("c").mul(name("gain")).mul(float(2.0)))),
                    pos(float(0.0)),
                    pos(float(1.0)),
                ],
            )
            .method("astype", vec![pos(name("np.float32"))]),
        );
        d.set(
            "at",
            name("me")
                .attr("attributes")
                .method("get", vec![pos(s(ATTR))])
                .or(name("me")
                    .attr("attributes")
                    .method("new", vec![pos(s(ATTR)), pos(s("FLOAT")), pos(s("POINT"))])),
        );
        d.expr(
            name("at")
                .attr("data")
                .method("foreach_set", vec![pos(s("value")), pos(name("c"))]),
        );
        let end_a = || name("ea").attr("T").at(int(0));
        let end_b = || name("ea").attr("T").at(int(1));
        d.set(
            "edge",
            ternary(
                call("len", vec![pos(name("ed"))]),
                call(
                    "float",
                    vec![pos(call(
                        "np.median",
                        vec![pos(call(
                            "np.linalg.norm",
                            vec![
                                pos(name("co").at(end_a()).sub(name("co").at(end_b()))),
                                kw("axis", int(1)),
                            ],
                        ))],
                    ))],
                ),
                float(0.0),
            ),
        );
        d.ret(tuple(vec![name("c"), name("edge")]));
    });
}

/// `_src(sock)`: a wrapped BSDF input's source, either the linked node output or its default.
fn def_src(b: &mut Block) {
    b.def("_src", &["sock"], |d| {
        d.if_(name("sock").attr("is_linked"), |t| {
            t.set("lk", name("sock").attr("links").at(int(0)));
            t.ret(dict(vec![
                (s("node"), name("lk").attr("from_node").attr("name")),
                (s("out"), name("lk").attr("from_socket").attr("identifier")),
            ]));
        });
        d.set("v", name("sock").attr("default_value"));
        d.ret(dict(vec![(
            s("value"),
            ternary(
                call("hasattr", vec![pos(name("v")), pos(s("__len__"))]),
                call("list", vec![pos(name("v"))]),
                name("v"),
            ),
        )]));
    });
}

/// `_image_node(nt, nm, path, uv, x, y)`: a mask image loaded as non-colour data, optional UV map.
fn def_image_node(b: &mut Block) {
    b.def("_image_node", &["nt", "nm", "path", "uv", "x", "y"], |d| {
        d.set(
            "node",
            name("nt")
                .attr("nodes")
                .method("get", vec![pos(name("nm"))])
                .or(name("nt")
                    .attr("nodes")
                    .method("new", vec![pos(s("ShaderNodeTexImage"))])),
        );
        d.assign(name("node").attr("name"), name("nm"));
        d.assign(
            name("node").attr("location"),
            tuple(vec![name("x"), name("y")]),
        );
        d.assign(
            name("node").attr("image"),
            call(
                "bpy.data.images.load",
                vec![
                    pos(call("bpy.path.abspath", vec![pos(name("path"))])),
                    kw("check_existing", boolean(true)),
                ],
            ),
        );
        d.assign(
            name("node")
                .attr("image")
                .attr("colorspace_settings")
                .attr("is_data"),
            boolean(true),
        );
        d.if_(name("uv"), |t| {
            t.set(
                "m",
                name("nt")
                    .attr("nodes")
                    .method("get", vec![pos(name("nm").add(s("_uv")))])
                    .or(name("nt")
                        .attr("nodes")
                        .method("new", vec![pos(s("ShaderNodeUVMap"))])),
            );
            t.assign(name("m").attr("name"), name("nm").add(s("_uv")));
            t.assign(name("m").attr("uv_map"), name("uv"));
            t.assign(
                name("m").attr("location"),
                tuple(vec![name("x").sub(int(200)), name("y")]),
            );
            t.expr(name("nt").attr("links").method(
                "new",
                vec![
                    pos(name("m").attr("outputs").at(s("UV"))),
                    pos(name("node").attr("inputs").at(s("Vector"))),
                ],
            ));
        });
        d.ret(name("node").attr("outputs").at(s("Color")));
    });
}

/// `_apply_mat(mat, ng, vals, curv_map, ao_map, uv)`: inserts the TX_Layers group in front of each
/// Principled BSDF and records the original sources in the `tx_layers` custom property.
fn def_apply_mat(b: &mut Block) {
    b.def(
        "_apply_mat",
        &["mat", "ng", "vals", "curv_map", "ao_map", "uv"],
        |d| {
            d.set("nt", name("mat").attr("node_tree"));
            d.set(
                "record",
                call(
                    "json.loads",
                    vec![pos(
                        name("mat").method("get", vec![pos(name("KEY")), pos(s("{}"))])
                    )],
                ),
            );
            d.for_(
                name("bsdf"),
                comp(
                    name("n"),
                    name("n"),
                    name("nt").attr("nodes"),
                    Some(name("n").attr("type").eq(s("BSDF_PRINCIPLED"))),
                ),
                |l| {
                    l.set("gname", name("TAG").add(name("bsdf").attr("name")));
                    l.set(
                        "gn",
                        name("nt")
                            .attr("nodes")
                            .method("get", vec![pos(name("gname"))]),
                    );
                    l.set("x", name("bsdf").attr("location").attr("x").sub(int(280)));
                    l.set("y", name("bsdf").attr("location").attr("y"));
                    l.if_(name("gn").is_none(), |t| {
                        t.set("rec", dict(vec![]));
                        t.for_(name("k"), name("WRAPPED"), |u| {
                            u.assign(
                                name("rec").at(name("k")),
                                call("_src", vec![pos(name("bsdf").attr("inputs").at(name("k")))]),
                            );
                        });
                        t.assign(name("record").at(name("bsdf").attr("name")), name("rec"));
                        t.set(
                            "gn",
                            name("nt")
                                .attr("nodes")
                                .method("new", vec![pos(s("ShaderNodeGroup"))]),
                        );
                        t.assign(name("gn").attr("name"), name("gname"));
                        t.assign(name("gn").attr("label"), s("TX Layers"));
                        t.assign(name("gn").attr("node_tree"), name("ng"));
                        t.assign(
                            name("gn").attr("location"),
                            tuple(vec![name("x"), name("y")]),
                        );
                    });
                    l.for_(
                        tuple(vec![name("k"), name("src")]),
                        name("record")
                            .at(name("bsdf").attr("name"))
                            .method("items", vec![]),
                        |u| {
                            u.if_else(
                                s("node")
                                    .is_in(name("src"))
                                    .and(name("src").at(s("node")).is_in(name("nt").attr("nodes"))),
                                |t| {
                                    t.expr(
                                        name("nt").attr("links").method(
                                            "new",
                                            vec![
                                                pos(name("nt")
                                                    .attr("nodes")
                                                    .at(name("src").at(s("node")))
                                                    .attr("outputs")
                                                    .at(name("src").at(s("out")))),
                                                pos(name("gn").attr("inputs").at(name("k"))),
                                            ],
                                        ),
                                    );
                                },
                                |t| {
                                    t.assign(
                                        name("gn")
                                            .attr("inputs")
                                            .at(name("k"))
                                            .attr("default_value"),
                                        name("src").at(s("value")),
                                    );
                                },
                            );
                            u.expr(name("nt").attr("links").method(
                                "new",
                                vec![
                                    pos(name("gn").attr("outputs").at(name("k"))),
                                    pos(name("bsdf").attr("inputs").at(name("k"))),
                                ],
                            ));
                        },
                    );
                    l.if_else(
                        name("curv_map"),
                        |t| {
                            t.expr(name("nt").attr("links").method(
                                "new",
                                vec![
                                    pos(call(
                                        "_image_node",
                                        vec![
                                            pos(name("nt")),
                                            pos(name("TAG").add(s("curv"))),
                                            pos(name("curv_map")),
                                            pos(name("uv")),
                                            pos(name("x").sub(int(260))),
                                            pos(name("y").sub(int(420))),
                                        ],
                                    )),
                                    pos(name("gn").attr("inputs").at(s("Curvature"))),
                                ],
                            ));
                        },
                        |t| {
                            t.set(
                                "at",
                                name("nt")
                                    .attr("nodes")
                                    .method("get", vec![pos(name("TAG").add(s("attr")))])
                                    .or(name("nt")
                                        .attr("nodes")
                                        .method("new", vec![pos(s("ShaderNodeAttribute"))])),
                            );
                            t.assign(name("at").attr("name"), name("TAG").add(s("attr")));
                            t.assign(name("at").attr("attribute_type"), s("GEOMETRY"));
                            t.assign(name("at").attr("attribute_name"), name("ATTR"));
                            t.assign(
                                name("at").attr("location"),
                                tuple(vec![name("x").sub(int(260)), name("y").sub(int(420))]),
                            );
                            t.expr(name("nt").attr("links").method(
                                "new",
                                vec![
                                    pos(name("at").attr("outputs").at(s("Fac"))),
                                    pos(name("gn").attr("inputs").at(s("Curvature"))),
                                ],
                            ));
                        },
                    );
                    l.if_(name("ao_map"), |t| {
                        t.expr(name("nt").attr("links").method(
                            "new",
                            vec![
                                pos(call(
                                    "_image_node",
                                    vec![
                                        pos(name("nt")),
                                        pos(name("TAG").add(s("ao"))),
                                        pos(name("ao_map")),
                                        pos(name("uv")),
                                        pos(name("x").sub(int(260))),
                                        pos(name("y").sub(int(700))),
                                    ],
                                )),
                                pos(name("gn").attr("inputs").at(s("AO"))),
                            ],
                        ));
                    });
                    l.for_(
                        tuple(vec![name("k"), name("v")]),
                        name("vals").method("items", vec![]),
                        |u| {
                            u.assign(
                                name("gn")
                                    .attr("inputs")
                                    .at(name("k"))
                                    .attr("default_value"),
                                name("v"),
                            );
                        },
                    );
                },
            );
            d.assign(
                name("mat").at(name("KEY")),
                call("json.dumps", vec![pos(name("record"))]),
            );
        },
    );
}

/// `_remove_mat(mat)`: restores each recorded input, drops the layer nodes and the record.
fn def_remove_mat(b: &mut Block) {
    b.def("_remove_mat", &["mat"], |d| {
        d.set("nt", name("mat").attr("node_tree"));
        d.set(
            "record",
            call(
                "json.loads",
                vec![pos(
                    name("mat").method("get", vec![pos(name("KEY")), pos(s("{}"))])
                )],
            ),
        );
        d.for_(
            tuple(vec![name("bname"), name("socks")]),
            name("record").method("items", vec![]),
            |l| {
                l.set(
                    "bsdf",
                    name("nt")
                        .attr("nodes")
                        .method("get", vec![pos(name("bname"))]),
                );
                l.if_(name("bsdf").is_none(), |t| {
                    t.cont();
                });
                l.for_(
                    tuple(vec![name("k"), name("src")]),
                    name("socks").method("items", vec![]),
                    |u| {
                        u.set("sk", name("bsdf").attr("inputs").at(name("k")));
                        u.for_(
                            name("lk"),
                            call("list", vec![pos(name("sk").attr("links"))]),
                            |t| {
                                t.expr(
                                    name("nt")
                                        .attr("links")
                                        .method("remove", vec![pos(name("lk"))]),
                                );
                            },
                        );
                        u.if_else(
                            s("node")
                                .is_in(name("src"))
                                .and(name("src").at(s("node")).is_in(name("nt").attr("nodes"))),
                            |t| {
                                t.expr(
                                    name("nt").attr("links").method(
                                        "new",
                                        vec![
                                            pos(name("nt")
                                                .attr("nodes")
                                                .at(name("src").at(s("node")))
                                                .attr("outputs")
                                                .at(name("src").at(s("out")))),
                                            pos(name("sk")),
                                        ],
                                    ),
                                );
                            },
                            |t| {
                                t.if_(s("value").is_in(name("src")), |v| {
                                    v.assign(
                                        name("sk").attr("default_value"),
                                        name("src").at(s("value")),
                                    );
                                });
                            },
                        );
                    },
                );
            },
        );
        d.for_(
            name("nd"),
            comp(
                name("nd"),
                name("nd"),
                name("nt").attr("nodes"),
                Some(
                    name("nd")
                        .attr("name")
                        .method("startswith", vec![pos(name("TAG"))]),
                ),
            ),
            |t| {
                t.expr(
                    name("nt")
                        .attr("nodes")
                        .method("remove", vec![pos(name("nd"))]),
                );
            },
        );
        d.if_(name("KEY").is_in(name("mat")), |t| {
            t.expr(name("mat").method("pop", vec![pos(name("KEY")), pos(none())]));
        });
    });
}

fn opt_str(v: &Option<String>) -> Expr {
    v.as_deref().map_or_else(none, s)
}

/// Embedded bpy program: builds the TX_Layers group, applies or removes it on the selected meshes'
/// Principled materials and reports the curvature band statistics.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.push(Stmt::Import("numpy".to_owned(), Some("np".to_owned())));
    b.import_from("mathutils.kdtree", &["KDTree"]);
    b.set("GROUP", s(GROUP));
    b.set("TAG", s(TAG));
    b.set("KEY", s(KEY));
    b.set("ATTR", s(ATTR));
    b.set("WRAPPED", list(WRAPPED.iter().map(|k| s(k)).collect()));
    def_curvature(&mut b);
    def_src(&mut b);
    def_image_node(&mut b);
    def_apply_mat(&mut b);
    def_remove_mat(&mut b);
    def_build_group(&mut b);
    helpers::object_mode(&mut b);
    select_objects(&mut b, "_sel", &o.objects, &[]);
    b.set(
        "obs",
        comp(
            name("o"),
            name("o"),
            name("_sel"),
            Some(name("o").attr("type").eq(s("MESH"))),
        ),
    );
    b.set("mats", list(vec![]));
    b.for_(name("ob"), name("obs"), |l| {
        l.for_(name("sl"), name("ob").attr("material_slots"), |u| {
            u.if_(
                name("sl")
                    .attr("material")
                    .and(name("sl").attr("material").attr("node_tree")),
                |t| {
                    t.if_(name("sl").attr("material").is_in(name("mats")).not(), |v| {
                        v.expr(
                            name("mats").method("append", vec![pos(name("sl").attr("material"))]),
                        );
                    });
                },
            );
        });
    });
    let obj_names = || comp(name("ob").attr("name"), name("ob"), name("obs"), None);
    let mat_names = || {
        call(
            "sorted",
            vec![pos(comp(
                name("m").attr("name"),
                name("m"),
                name("mats"),
                None,
            ))],
        )
    };
    if o.remove {
        b.for_(name("m"), name("mats"), |l| {
            l.expr(call("_remove_mat", vec![pos(name("m"))]));
        });
        b.for_(name("ob"), name("obs"), |l| {
            l.if_(
                name("ATTR").is_in(name("ob").attr("data").attr("attributes")),
                |t| {
                    t.expr(name("ob").attr("data").attr("attributes").method(
                        "remove",
                        vec![pos(
                            name("ob").attr("data").attr("attributes").at(name("ATTR")),
                        )],
                    ));
                },
            );
        });
        b.set(
            "res",
            dict(vec![
                (s("ok"), boolean(true)),
                (s("removed"), mat_names()),
                (s("objects"), obj_names()),
            ]),
        );
    } else {
        b.set(
            "res",
            dict(vec![
                (s("ok"), boolean(true)),
                (s("objects"), obj_names()),
                (s("materials"), mat_names()),
            ]),
        );
        b.set(
            "no_mat",
            comp(
                name("ob").attr("name"),
                name("ob"),
                name("obs"),
                Some(
                    call(
                        "any",
                        vec![pos(comp(
                            name("sl").attr("material"),
                            name("sl"),
                            name("ob").attr("material_slots"),
                            None,
                        ))],
                    )
                    .not(),
                ),
            ),
        );
        b.if_(name("no_mat"), |t| {
            t.assign(
                name("res").at(s("warning")),
                s("no material (skipped): ").add(call("str", vec![pos(name("no_mat"))])),
            );
        });
        if o.curvature_map.is_none() {
            b.set("coarse", list(vec![]));
            b.set("stats", dict(vec![]));
            b.for_(name("ob"), name("obs"), |l| {
                l.assign(
                    tuple(vec![name("c"), name("edge")]),
                    call(
                        "curvature_attribute",
                        vec![
                            pos(name("ob")),
                            pos(float(o.edge_width)),
                            pos(float(o.gain)),
                        ],
                    ),
                );
                let pct = |op_rhs: Expr, cmp: fn(Expr, Expr) -> Expr| {
                    call(
                        "round",
                        vec![
                            pos(call(
                                "float",
                                vec![pos(cmp(name("c"), op_rhs).method("mean", vec![]))],
                            )
                            .mul(int(100))),
                            pos(int(1)),
                        ],
                    )
                };
                l.assign(
                    name("stats").at(name("ob").attr("name")),
                    dict(vec![
                        (s("convex_verts_pct"), pct(float(0.65), |a, b| a.gt(b))),
                        (s("concave_verts_pct"), pct(float(0.35), |a, b| a.lt(b))),
                    ]),
                );
                l.if_(name("edge").gt(float(4.0 * o.edge_width)), |t| {
                    t.expr(name("coarse").method("append", vec![pos(name("ob").attr("name"))]));
                });
            });
            b.assign(name("res").at(s("curvature")), name("stats"));
            b.if_(name("coarse"), |t| {
                t.assign(
                    name("res").at(s("note")),
                    call("str", vec![pos(name("coarse"))]).add(s(": low vertex density, wear spreads over whole faces. Bake a curvature map (bake_maps.py --maps normal curvature) and pass --curvature-map")),
                );
            });
        } else {
            b.if_(
                call(
                    "any",
                    vec![pos(comp(
                        name("ob").attr("data").attr("uv_layers").not(),
                        name("ob"),
                        name("obs"),
                        None,
                    ))],
                ),
                |t| {
                    t.raise(call(
                        "ValueError",
                        vec![pos(s("--curvature-map/--ao-map need a UV map"))],
                    ));
                },
            );
        }
        b.set("ng", call("_build_group", vec![]));
        b.set(
            "vals",
            dict(vec![
                (s("Wear"), float(o.wear)),
                (s("Grime"), float(o.grime)),
                (s("Dust"), float(o.dust)),
                (s("Rust"), float(o.rust)),
                (s("Breakup"), float(o.breakup)),
                (s("Scale"), float(o.scale)),
                (s("Under Color"), rgba(srgb_to_linear(o.under_color))),
                (s("Under Metallic"), float(o.under_metallic)),
                (s("Under Roughness"), float(o.under_roughness)),
                (s("Grime Color"), rgba(srgb_to_linear(o.grime_color))),
                (s("Dust Color"), rgba(srgb_to_linear(o.dust_color))),
            ]),
        );
        b.for_(name("m"), name("mats"), |l| {
            l.expr(call(
                "_apply_mat",
                vec![
                    pos(name("m")),
                    pos(name("ng")),
                    pos(name("vals")),
                    pos(opt_str(&o.curvature_map)),
                    pos(opt_str(&o.ao_map)),
                    pos(opt_str(&o.uv)),
                ],
            ));
        });
        b.assign(
            name("res").at(s("params")),
            dict(vec![
                (s("Wear"), float(o.wear)),
                (s("Grime"), float(o.grime)),
                (s("Dust"), float(o.dust)),
                (s("Rust"), float(o.rust)),
                (s("Breakup"), float(o.breakup)),
                (s("Scale"), float(o.scale)),
            ]),
        );
    }
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("res").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("res"))]));
    b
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
            objects: vec![],
            wear: 0.0,
            grime: 0.0,
            dust: 0.0,
            rust: 0.0,
            breakup: 0.3,
            scale: 0.1,
            edge_width: 0.02,
            gain: 1.0,
            under_color: [0.56, 0.57, 0.58],
            under_metallic: 1.0,
            under_roughness: 0.35,
            grime_color: [0.22, 0.19, 0.15],
            dust_color: [0.71, 0.67, 0.6],
            curvature_map: None,
            ao_map: None,
            uv: None,
            remove: false,
            save: None,
            blend: None,
        }
    }

    #[test]
    fn srgb_to_linear_maps_endpoints_and_midtone() {
        let black = srgb_to_linear([0.0, 0.0, 0.0]);
        assert_eq!(black, [0.0, 0.0, 0.0, 1.0]);
        let white = srgb_to_linear([1.0, 1.0, 1.0]);
        assert!((white[0] - 1.0).abs() < 1e-12);
        // sRGB 0.5 is about 0.214 linear.
        let mid = srgb_to_linear([0.5, 0.5, 0.5]);
        assert!((mid[0] - 0.214).abs() < 1e-3);
    }

    #[test]
    fn apply_program_builds_point_attribute_curvature_and_reports_stats() {
        let src = render(&program(&base()));
        assert!(src.contains("def curvature_attribute("));
        assert!(src.contains("res['curvature'] = stats"));
        assert!(src.contains("res['params'] = {"));
        assert!(src.contains("'Under Color'"));
        assert!(src.contains("_apply_mat(m, ng, vals, None, None, None)"));
        assert!(src.contains("_emit(res)"));
    }

    #[test]
    fn baked_curvature_map_skips_computed_attribute_stats() {
        let mut o = base();
        o.curvature_map = Some("//bake/curv.png".into());
        o.uv = Some("UVMap".into());
        let src = render(&program(&o));
        assert!(!src.contains("res['curvature']"));
        assert!(src.contains("'need a UV map'") || src.contains("need a UV map"));
        assert!(src.contains("_apply_mat(m, ng, vals, '//bake/curv.png', None, 'UVMap')"));
    }

    #[test]
    fn remove_program_restores_and_skips_apply_report() {
        let mut o = base();
        o.remove = true;
        let src = render(&program(&o));
        assert!(src.contains("_remove_mat(m)"));
        assert!(src.contains("'removed'"));
        assert!(!src.contains("res['params']"));
        assert!(!src.contains("_apply_mat(m,"));
    }

    #[test]
    fn save_path_is_recorded_in_result() {
        let mut o = base();
        o.save = Some("/tmp/layers.blend".into());
        let src = render(&program(&o));
        assert!(src.contains("res['saved'] = '/tmp/layers.blend'"));
    }
}
