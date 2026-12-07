//! Port of `blender-stylized-npr`'s `toon_setup.py`: banded toon shading, shadow tint, rim, hard
//! specular, inverted-hull outlines, smoothed outline normals and an optional Line Art pass.
//!
//! Flag combinations and colour linearisation resolve natively; the emitted bpy program holds only
//! the node-group, material, modifier and light statements the chosen flags need.

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, Stmt, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s,
    ternary, tuple,
};

const GROUP: &str = "NPR_Toon";
const TAG: &str = "NPR_";
const KEY: &str = "npr_toon";
const OUTLINE_MAT: &str = "NPR_M_Outline";
const OUTLINE_MOD: &str = "NPR_Outline";
const NORMAL_ATTR: &str = "NPR_OutlineNormal";
const LINEART: &str = "NPR_LineArt";
const LINE_MAT: &str = "NPR_M_Line";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Lighting {
    /// N.L against one sun through drivers (Cycles and EEVEE; matches engine toon shaders).
    Key,
    /// EEVEE Shader to RGB: reacts to every light and cast shadows.
    Scene,
}

pub struct Options {
    pub objects: Vec<String>,
    /// Shading bands: 2 or 3.
    pub bands: u8,
    /// sRGB shadow multiplier.
    pub shadow_tint: [f64; 3],
    pub threshold: f64,
    pub softness: f64,
    pub rim: f64,
    pub spec: f64,
    pub lighting: Lighting,
    /// Sun object for key lighting (default: first sun, created if missing).
    pub light: Option<String>,
    /// Outline width in metres; 0 disables outlines.
    pub outline: f64,
    /// sRGB outline and Line Art colour.
    pub outline_color: [f64; 3],
    /// Vertex group scaling the outline width.
    pub outline_group: Option<String>,
    pub smooth_normals: bool,
    pub line_art: bool,
    pub line_radius: f64,
    /// Restore materials, slots, modifiers and view transform instead of applying the look.
    pub remove: bool,
    pub save: Option<String>,
}

fn srgb_to_lin(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `_lin(c)`: sRGB to linear RGBA tuple with alpha 1.
fn lin(c: [f64; 3]) -> Expr {
    let mut v: Vec<Expr> = c.iter().map(|x| float(srgb_to_lin(*x))).collect();
    v.push(float(1.0));
    tuple(v)
}

/// A node input: a link from another socket, or a constant default value.
#[derive(Clone)]
enum Sock {
    Link(Expr),
    Val(Expr),
}

fn val(x: f64) -> Sock {
    Sock::Val(float(x))
}

fn rgba(c: (f64, f64, f64)) -> Sock {
    Sock::Val(tuple(vec![float(c.0), float(c.1), float(c.2), float(1.0)]))
}

fn inp(var: &str, key: Expr) -> Expr {
    name(var).attr("inputs").at(key)
}

fn out_at(var: &str, key: Expr) -> Sock {
    Sock::Link(name(var).attr("outputs").at(key))
}

/// Wires `v` into the input socket `target` (a link, or a default value).
fn set_input(b: &mut Block, target: Expr, v: Sock) {
    match v {
        Sock::Link(from) => {
            b.expr(
                name("nt")
                    .attr("links")
                    .method("new", vec![pos(from), pos(target)]),
            );
        }
        Sock::Val(value) => {
            b.assign(target.attr("default_value"), value);
        }
    }
}

fn link(b: &mut Block, from: Expr, to: Expr) {
    b.expr(
        name("nt")
            .attr("links")
            .method("new", vec![pos(from), pos(to)]),
    );
}

/// Emits node-group construction statements as straight-line Python with unique temp names.
/// Mirrors the `_G` helper class of `toon_setup.py`.
struct Graph {
    next: usize,
}

impl Graph {
    fn new() -> Self {
        Self { next: 0 }
    }

    fn node(&mut self, b: &mut Block, kind: &str, props: Vec<(&str, Expr)>) -> String {
        let var = format!("_n{}", self.next);
        self.next += 1;
        b.set(
            &var,
            name("nt").attr("nodes").method("new", vec![pos(s(kind))]),
        );
        for (k, v) in props {
            b.assign(name(&var).attr(k), v);
        }
        var
    }

    fn math(&mut self, b: &mut Block, op: &str, a: Sock, c: Sock, clamp: bool) -> Sock {
        let var = self.node(
            b,
            "ShaderNodeMath",
            vec![("operation", s(op)), ("use_clamp", boolean(clamp))],
        );
        set_input(b, inp(&var, int(0)), a);
        set_input(b, inp(&var, int(1)), c);
        out_at(&var, int(0))
    }

    fn vmath(&mut self, b: &mut Block, op: &str, a: Sock, c: Option<Sock>) -> Sock {
        let var = self.node(b, "ShaderNodeVectorMath", vec![("operation", s(op))]);
        set_input(b, inp(&var, int(0)), a);
        if let Some(c) = c {
            set_input(b, inp(&var, int(1)), c);
        }
        out_at(
            &var,
            s(if op == "DOT_PRODUCT" {
                "Value"
            } else {
                "Vector"
            }),
        )
    }

    /// `_G.step`: smoothstep edge at `edge` with width `soft` on each side.
    fn step(&mut self, b: &mut Block, v: Sock, edge: Sock, soft: Sock) -> Sock {
        let var = self.node(
            b,
            "ShaderNodeMapRange",
            vec![
                ("interpolation_type", s("SMOOTHSTEP")),
                ("clamp", boolean(true)),
            ],
        );
        set_input(b, inp(&var, int(0)), v);
        let lo = self.math(b, "SUBTRACT", edge.clone(), soft.clone(), false);
        set_input(b, inp(&var, int(1)), lo);
        let hi = self.math(b, "ADD", edge, soft, false);
        set_input(b, inp(&var, int(2)), hi);
        out_at(&var, int(0))
    }

    /// `_G.mix` on RGBA sockets: factor, A (6), B (7); result is output 2.
    fn mix(&mut self, b: &mut Block, fac: Sock, a: Sock, c: Sock, blend: &str) -> Sock {
        let var = self.node(
            b,
            "ShaderNodeMix",
            vec![("data_type", s("RGBA")), ("blend_type", s(blend))],
        );
        set_input(b, inp(&var, int(0)), fac);
        set_input(b, inp(&var, int(6)), a);
        set_input(b, inp(&var, int(7)), c);
        out_at(&var, int(2))
    }
}

fn floats(v: &[f64]) -> Expr {
    if v.len() == 1 {
        float(v[0])
    } else {
        tuple(v.iter().map(|x| float(*x)).collect())
    }
}

fn outp(var: &str, key: Expr) -> Expr {
    name(var).attr("outputs").at(key)
}

/// `build_group()`: the `NPR_Toon` node group, banded ramp with shadow tint, mid band, hard
/// specular, rim and an emission output. Mirrors the Python `_G` graph statement for statement.
fn def_build_group(b: &mut Block) {
    b.def("build_group", &[], |d| {
        d.set(
            "_ng",
            name("bpy")
                .attr("data")
                .attr("node_groups")
                .method("get", vec![pos(s(GROUP))])
                .or(name("bpy")
                    .attr("data")
                    .attr("node_groups")
                    .method("new", vec![pos(s(GROUP)), pos(s("ShaderNodeTree"))])),
        );
        d.expr(name("_ng").attr("nodes").method("clear", vec![]));
        d.expr(name("_ng").attr("interface").method("clear", vec![]));
        let sockets: [(&str, &str, Expr); 9] = [
            ("Base Color", "Color", floats(&[0.8, 0.8, 0.8, 1.0])),
            ("Light Direction", "Vector", floats(&[0.3, -0.5, 0.8])),
            ("Scene Lighting", "Float", float(0.0)),
            ("Bands", "Float", float(2.0)),
            ("Threshold", "Float", float(0.0)),
            ("Softness", "Float", float(0.02)),
            ("Shadow Tint", "Color", floats(&[0.32, 0.27, 0.52, 1.0])),
            ("Rim", "Float", float(0.0)),
            ("Specular", "Float", float(0.0)),
        ];
        for (nm, kind, dflt) in sockets {
            d.set(
                "_sk",
                name("_ng").attr("interface").method(
                    "new_socket",
                    vec![
                        pos(s(nm)),
                        kw("in_out", s("INPUT")),
                        kw("socket_type", s(&format!("NodeSocket{kind}"))),
                    ],
                ),
            );
            d.assign(name("_sk").attr("default_value"), dflt);
        }
        d.set(
            "_sk",
            name("_ng").attr("interface").method(
                "new_socket",
                vec![
                    pos(s("Shader")),
                    kw("in_out", s("OUTPUT")),
                    kw("socket_type", s("NodeSocketShader")),
                ],
            ),
        );
        d.set("nt", name("_ng"));
        let mut g = Graph::new();
        let gi = g.node(d, "NodeGroupInput", vec![]);
        let go = g.node(d, "NodeGroupOutput", vec![]);
        let i_ = |k: &str| out_at(&gi, s(k));
        let geo = g.node(d, "ShaderNodeNewGeometry", vec![]);
        let nrm = out_at(&geo, s("Normal"));
        let view = out_at(&geo, s("Incoming"));
        let l = g.vmath(d, "NORMALIZE", i_("Light Direction"), None);
        let ndl = g.vmath(d, "DOT_PRODUCT", nrm.clone(), Some(l.clone()));
        // scene lighting (EEVEE): luminance of a lit white diffuse, remapped to the -1..1 range
        let s2r = g.node(d, "ShaderNodeShaderToRGB", vec![]);
        let dif = g.node(d, "ShaderNodeBsdfDiffuse", vec![]);
        link(d, outp(&dif, int(0)), inp(&s2r, int(0)));
        let lum = g.node(d, "ShaderNodeRGBToBW", vec![]);
        link(d, outp(&s2r, s("Color")), inp(&lum, int(0)));
        let scene_v = g.node(d, "ShaderNodeMapRange", vec![("clamp", boolean(false))]);
        link(d, outp(&lum, int(0)), inp(&scene_v, int(0)));
        for (idx, v) in [(1, 0.0), (2, 0.6), (3, -1.0), (4, 1.0)] {
            d.assign(inp(&scene_v, int(idx)).attr("default_value"), float(v));
        }
        let shade = g.node(d, "ShaderNodeMix", vec![("data_type", s("FLOAT"))]);
        set_input(d, inp(&shade, int(0)), i_("Scene Lighting"));
        set_input(d, inp(&shade, int(2)), ndl);
        set_input(d, inp(&shade, int(3)), out_at(&scene_v, int(0)));
        let sh = out_at(&shade, int(0));
        let lit = g.step(d, sh.clone(), i_("Threshold"), i_("Softness"));
        // optional mid band (Bands >= 3) halfway between shadow and light, 0.45 above the threshold
        let mid_edge = g.math(d, "ADD", i_("Threshold"), val(0.45), false);
        let mid_step = g.step(d, sh.clone(), mid_edge, i_("Softness"));
        let bands_gt = g.math(d, "GREATER_THAN", i_("Bands"), val(2.5), false);
        let mid = g.math(d, "MULTIPLY", mid_step, bands_gt, false);
        let shadow_col = g.mix(d, val(1.0), i_("Base Color"), i_("Shadow Tint"), "MULTIPLY");
        let mid_col = g.mix(d, val(0.5), shadow_col.clone(), i_("Base Color"), "MIX");
        let three = g.math(d, "GREATER_THAN", i_("Bands"), val(2.5), false);
        let inner_mid = g.mix(d, mid, mid_col, i_("Base Color"), "MIX");
        let banded = g.mix(d, three, i_("Base Color"), inner_mid, "MIX");
        let mut col = g.mix(d, lit.clone(), shadow_col, banded, "MIX");
        // hard specular: N.H above 1 - size (Blinn half vector), only on the lit side
        let sum = g.vmath(d, "ADD", l.clone(), Some(view.clone()));
        let h = g.vmath(d, "NORMALIZE", sum, None);
        let spec_on = g.math(d, "GREATER_THAN", i_("Specular"), val(0.0), false);
        let dot_nh = g.vmath(d, "DOT_PRODUCT", nrm.clone(), Some(h));
        let spec_mul = g.math(d, "MULTIPLY", i_("Specular"), val(0.03), false);
        let spec_edge = g.math(d, "SUBTRACT", val(1.0), spec_mul, false);
        let spec0 = g.step(d, dot_nh, spec_edge, val(0.002));
        let spec1 = g.math(d, "MULTIPLY", spec0, lit.clone(), false);
        let spec = g.math(d, "MULTIPLY", spec1, spec_on, false);
        col = g.mix(d, spec, col, rgba((1.0, 1.0, 1.0)), "SCREEN");
        // rim: grazing angles on the lit side
        let lw = g.node(d, "ShaderNodeLayerWeight", vec![]);
        d.assign(inp(&lw, s("Blend")).attr("default_value"), float(0.5));
        let rim_mul = g.math(d, "MULTIPLY", i_("Rim"), val(0.35), false);
        let rim_edge = g.math(d, "SUBTRACT", val(1.0), rim_mul, false);
        let rim0 = g.step(d, out_at(&lw, s("Facing")), rim_edge, val(0.02));
        let rim1 = g.math(d, "MULTIPLY", rim0, lit, false);
        let rim_on = g.math(d, "GREATER_THAN", i_("Rim"), val(0.0), false);
        let rim2 = g.math(d, "MULTIPLY", rim1, rim_on, false);
        let rim_fac = g.math(d, "MULTIPLY", rim2, val(0.6), false);
        col = g.mix(d, rim_fac, col, rgba((1.0, 1.0, 1.0)), "SCREEN");
        let em = g.node(d, "ShaderNodeEmission", vec![]);
        set_input(d, inp(&em, s("Color")), col);
        link(d, outp(&em, int(0)), inp(&go, int(0)));
        d.ret(name("_ng"));
    });
}

/// `nt.nodes.new(kind)` bound to `var`, inside a def that has `nt` in scope.
fn new_node(b: &mut Block, var: &str, kind: &str) {
    b.set(
        var,
        name("nt").attr("nodes").method("new", vec![pos(s(kind))]),
    );
}

/// `_node(tree, type_)`: first node of `type_`, or None (names are localized, never look up by name).
fn def_node(b: &mut Block) {
    b.def("_node", &["tree", "type_"], |d| {
        d.ret(helpers::first_or_none(comp(
            name("n"),
            name("n"),
            name("tree").attr("nodes"),
            Some(name("n").attr("type").eq(name("type_"))),
        )));
    });
}

/// `_outline_material(color)`: backface-only emission shell (flipped hull), dithered and culled.
fn def_outline_material(b: &mut Block) {
    b.def("_outline_material", &["color"], |d| {
        d.set(
            "mat",
            name("bpy")
                .attr("data")
                .attr("materials")
                .method("get", vec![pos(s(OUTLINE_MAT))])
                .or(name("bpy")
                    .attr("data")
                    .attr("materials")
                    .method("new", vec![pos(s(OUTLINE_MAT))])),
        );
        d.set("nt", name("mat").attr("node_tree"));
        d.expr(name("nt").attr("nodes").method("clear", vec![]));
        new_node(d, "out", "ShaderNodeOutputMaterial");
        new_node(d, "em", "ShaderNodeEmission");
        new_node(d, "tr", "ShaderNodeBsdfTransparent");
        new_node(d, "mx", "ShaderNodeMixShader");
        new_node(d, "geo", "ShaderNodeNewGeometry");
        d.assign(inp("em", s("Color")).attr("default_value"), name("color"));
        // flipped hull: only its far shell faces us
        link(d, outp("geo", s("Backfacing")), inp("mx", int(0)));
        link(d, outp("em", int(0)), inp("mx", int(1)));
        link(d, outp("tr", int(0)), inp("mx", int(2)));
        link(d, outp("mx", int(0)), inp("out", s("Surface")));
        // EEVEE/Workbench cull; Cycles relies on the Backfacing mix
        d.assign(name("mat").attr("use_backface_culling"), boolean(true));
        d.assign(name("mat").attr("surface_render_method"), s("DITHERED"));
        d.ret(name("mat"));
    });
}

/// `_key_light(name)`: the named object, else the first sun, else a new sun `NPR_Key`.
fn def_key_light(b: &mut Block) {
    b.def("_key_light", &["name"], |d| {
        d.if_(name("name"), |t| {
            t.ret(name("bpy").attr("data").attr("objects").at(name("name")));
        });
        d.set(
            "sun",
            helpers::first_or_none(comp(
                name("o"),
                name("o"),
                name("bpy").attr("context").attr("scene").attr("objects"),
                Some(
                    name("o")
                        .attr("type")
                        .eq(s("LIGHT"))
                        .and(name("o").attr("data").attr("type").eq(s("SUN"))),
                ),
            )),
        );
        d.if_(name("sun").identical_none(), |t| {
            t.set(
                "sun",
                name("bpy").attr("data").attr("objects").method(
                    "new",
                    vec![
                        pos(s("NPR_Key")),
                        pos(name("bpy")
                            .attr("data")
                            .attr("lights")
                            .method("new", vec![pos(s("NPR_Key")), pos(s("SUN"))])),
                    ],
                ),
            );
            t.expr(
                name("bpy")
                    .attr("context")
                    .attr("scene")
                    .attr("collection")
                    .attr("objects")
                    .method("link", vec![pos(name("sun"))]),
            );
            t.assign(
                name("sun").attr("rotation_euler"),
                tuple(vec![float(0.7), float(0.0), float(0.6)]),
            );
            t.assign(name("sun").attr("data").attr("energy"), float(3.0));
        });
        d.ret(name("sun"));
    });
}

/// `_drive_light(sock, sun)`: Light Direction = the sun's local +Z in world space (the sun shines
/// along -Z). Unrolled over the three components.
fn def_drive_light(b: &mut Block) {
    b.def("_drive_light", &["sock", "sun"], |d| {
        for i in 0..3i64 {
            d.set(
                "fc",
                name("sock").method("driver_add", vec![pos(s("default_value")), pos(int(i))]),
            );
            d.set("drv", name("fc").attr("driver"));
            d.assign(name("drv").attr("type"), s("SCRIPTED"));
            d.for_(
                name("v"),
                call("list", vec![pos(name("drv").attr("variables"))]),
                |g| {
                    g.expr(
                        name("drv")
                            .attr("variables")
                            .method("remove", vec![pos(name("v"))]),
                    );
                },
            );
            d.set("var", name("drv").attr("variables").method("new", vec![]));
            d.assign(name("var").attr("name"), s("m"));
            d.assign(name("var").attr("type"), s("SINGLE_PROP"));
            d.assign(
                name("var").attr("targets").at(int(0)).attr("id"),
                name("sun"),
            );
            d.assign(
                name("var").attr("targets").at(int(0)).attr("data_path"),
                s(&format!("matrix_world[2][{i}]")),
            );
            d.assign(name("drv").attr("expression"), s("m"));
        }
    });
}

/// `_apply_mat(mat, ng, vals, sun)`: routes the active output's Surface through the NPR group,
/// remembering the original Surface link on first use. Re-runs re-wire (rebuilding the group drops links).
fn def_apply_mat(b: &mut Block) {
    b.def("_apply_mat", &["mat", "ng", "vals", "sun"], |d| {
        d.set("nt", name("mat").attr("node_tree"));
        d.set(
            "out",
            helpers::first_or_none(comp(
                name("n"),
                name("n"),
                name("nt").attr("nodes"),
                Some(
                    name("n")
                        .attr("type")
                        .eq(s("OUTPUT_MATERIAL"))
                        .and(name("n").attr("is_active_output")),
                ),
            )),
        );
        d.set(
            "bsdf",
            call("_node", vec![pos(name("nt")), pos(s("BSDF_PRINCIPLED"))]),
        );
        d.if_(name("out").identical_none(), |t| {
            t.ret(boolean(false));
        });
        d.set(
            "gn",
            name("nt")
                .attr("nodes")
                .method("get", vec![pos(s(&format!("{TAG}toon")))]),
        );
        d.set("surf", name("out").attr("inputs").at(s("Surface")));
        d.if_(name("gn").identical_none(), |t| {
            t.set("rec", dict(vec![(s("out"), name("out").attr("name"))]));
            t.if_(name("surf").attr("is_linked"), |u| {
                u.assign(
                    name("rec").at(s("from")),
                    list(vec![
                        name("surf")
                            .attr("links")
                            .at(int(0))
                            .attr("from_node")
                            .attr("name"),
                        name("surf")
                            .attr("links")
                            .at(int(0))
                            .attr("from_socket")
                            .attr("identifier"),
                    ]),
                );
            });
            t.assign(
                name("mat").at(s(KEY)),
                call("json.dumps", vec![pos(name("rec"))]),
            );
            t.set(
                "gn",
                name("nt")
                    .attr("nodes")
                    .method("new", vec![pos(s("ShaderNodeGroup"))]),
            );
            t.assign(name("gn").attr("name"), s(&format!("{TAG}toon")));
            t.assign(name("gn").attr("label"), s("NPR Toon"));
            t.assign(name("gn").attr("node_tree"), name("ng"));
            t.assign(
                name("gn").attr("location"),
                tuple(vec![
                    name("out").attr("location").attr("x").sub(int(220)),
                    name("out").attr("location").attr("y").add(int(220)),
                ]),
            );
        });
        d.if_(name("bsdf").not_identical_none(), |t| {
            t.set("bc", name("bsdf").attr("inputs").at(s("Base Color")));
            t.if_else(
                name("bc").attr("is_linked"),
                |u| {
                    u.expr(name("nt").attr("links").method(
                        "new",
                        vec![
                            pos(name("bc").attr("links").at(int(0)).attr("from_socket")),
                            pos(name("gn").attr("inputs").at(s("Base Color"))),
                        ],
                    ));
                },
                |u| {
                    u.assign(
                        name("gn")
                            .attr("inputs")
                            .at(s("Base Color"))
                            .attr("default_value"),
                        name("bc").attr("default_value"),
                    );
                },
            );
        });
        d.expr(name("nt").attr("links").method(
            "new",
            vec![
                pos(name("gn").attr("outputs").at(int(0))),
                pos(name("surf")),
            ],
        ));
        d.for_(
            tuple(vec![name("k"), name("v")]),
            name("vals").method("items", vec![]),
            |t| {
                t.assign(
                    name("gn")
                        .attr("inputs")
                        .at(name("k"))
                        .attr("default_value"),
                    name("v"),
                );
            },
        );
        d.if_(name("sun").not_identical_none(), |t| {
            t.expr(call(
                "_drive_light",
                vec![
                    pos(name("gn").attr("inputs").at(s("Light Direction"))),
                    pos(name("sun")),
                ],
            ));
        });
        d.ret(boolean(true));
    });
}

/// `_remove_mat(mat)`: deletes every NPR node, drops light drivers, restores the original Surface link.
fn def_remove_mat(b: &mut Block) {
    b.def("_remove_mat", &["mat"], |d| {
        d.set("nt", name("mat").attr("node_tree"));
        d.set(
            "rec",
            call(
                "json.loads",
                vec![pos(
                    name("mat").method("get", vec![pos(s(KEY)), pos(s("{}"))])
                )],
            ),
        );
        d.set(
            "out",
            name("nt").attr("nodes").method(
                "get",
                vec![pos(
                    name("rec").method("get", vec![pos(s("out")), pos(s(""))])
                )],
            ),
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
                        .method("startswith", vec![pos(s(TAG))]),
                ),
            ),
            |t| {
                t.if_(
                    name("nd")
                        .attr("inputs")
                        .method("get", vec![pos(s("Light Direction"))])
                        .not_identical_none(),
                    |u| {
                        u.expr(
                            name("nd")
                                .attr("inputs")
                                .at(s("Light Direction"))
                                .method("driver_remove", vec![pos(s("default_value"))]),
                        );
                    },
                );
                t.expr(
                    name("nt")
                        .attr("nodes")
                        .method("remove", vec![pos(name("nd"))]),
                );
            },
        );
        d.if_(
            name("out")
                .not_identical_none()
                .and(s("from").in_(name("rec")))
                .and(
                    name("rec")
                        .at(s("from"))
                        .at(int(0))
                        .in_(name("nt").attr("nodes")),
                ),
            |t| {
                t.expr(name("nt").attr("links").method(
                    "new",
                    vec![
                        pos(name("nt")
                            .attr("nodes")
                            .at(name("rec").at(s("from")).at(int(0)))
                            .attr("outputs")
                            .at(name("rec").at(s("from")).at(int(1)))),
                        pos(name("out").attr("inputs").at(s("Surface"))),
                    ],
                ));
            },
        );
        d.if_(s(KEY).in_(name("mat")), |t| {
            t.expr(name("mat").method("pop", vec![pos(s(KEY)), pos(none())]));
        });
    });
}

/// `_line_art(radius, color)`: a grease-pencil Line Art object fed from the scene (color already linear).
fn def_line_art(b: &mut Block) {
    b.def("_line_art", &["radius", "color"], |d| {
        d.set(
            "ob",
            name("bpy")
                .attr("data")
                .attr("objects")
                .method("get", vec![pos(s(LINEART))]),
        );
        d.if_(name("ob").identical_none(), |t| {
            t.set(
                "gp",
                name("bpy")
                    .attr("data")
                    .attr("grease_pencils")
                    .method("new", vec![pos(s(LINEART))]),
            );
            t.expr(
                name("gp")
                    .attr("layers")
                    .method("new", vec![pos(s("Lines"))]),
            );
            t.set(
                "ob",
                name("bpy")
                    .attr("data")
                    .attr("objects")
                    .method("new", vec![pos(s(LINEART)), pos(name("gp"))]),
            );
            t.expr(
                name("bpy")
                    .attr("context")
                    .attr("scene")
                    .attr("collection")
                    .attr("objects")
                    .method("link", vec![pos(name("ob"))]),
            );
        });
        d.set("gp", name("ob").attr("data"));
        d.set(
            "mat",
            name("bpy")
                .attr("data")
                .attr("materials")
                .method("get", vec![pos(s(LINE_MAT))])
                .or(name("bpy")
                    .attr("data")
                    .attr("materials")
                    .method("new", vec![pos(s(LINE_MAT))])),
        );
        d.if_(name("mat").attr("is_grease_pencil").not(), |t| {
            t.expr(
                name("bpy")
                    .attr("data")
                    .attr("materials")
                    .method("create_gpencil_data", vec![pos(name("mat"))]),
            );
        });
        d.assign(
            name("mat").attr("grease_pencil").attr("color"),
            name("color"),
        );
        d.if_(
            name("mat")
                .attr("name")
                .in_(name("gp").attr("materials"))
                .not(),
            |t| {
                t.expr(
                    name("gp")
                        .attr("materials")
                        .method("append", vec![pos(name("mat"))]),
                );
            },
        );
        d.set(
            "md",
            name("ob")
                .attr("modifiers")
                .method("get", vec![pos(s("LineArt"))])
                .or(name("ob")
                    .attr("modifiers")
                    .method("new", vec![pos(s("LineArt")), pos(s("LINEART"))])),
        );
        d.assign(name("md").attr("source_type"), s("SCENE"));
        d.assign(name("md").attr("target_layer"), s("Lines"));
        d.assign(name("md").attr("target_material"), name("mat"));
        d.assign(name("md").attr("use_contour"), boolean(true));
        d.assign(name("md").attr("use_crease"), boolean(true));
        d.assign(name("md").attr("use_intersection"), boolean(true));
        d.assign(name("md").attr("radius"), name("radius"));
        d.ret(name("ob").attr("name"));
    });
}

/// `smooth_outline_normals(ob)`: position-welded normal in tangent space, packed 0.5 + 0.5 n into
/// NPR_OutlineNormal; returns the minimum tangent-space z.
fn def_smooth_normals(b: &mut Block) {
    b.def("smooth_outline_normals", &["ob"], |d| {
        let xyz = |v: &str| name(v).method("reshape", vec![pos(int(-1)), pos(int(3))]);
        d.set("me", name("ob").attr("data"));
        d.if_(name("me").attr("uv_layers").not(), |t| {
            t.raise(call(
                "ValueError",
                vec![pos(name("ob")
                    .attr("name")
                    .add(s(": --smooth-normals needs a UV map (tangent space)")))],
            ));
        });
        d.expr(name("me").method(
            "calc_tangents",
            vec![kw(
                "uvmap",
                name("me").attr("uv_layers").attr("active").attr("name"),
            )],
        ));
        d.set("nl", call("len", vec![pos(name("me").attr("loops"))]));
        d.set("nv", call("len", vec![pos(name("me").attr("vertices"))]));
        d.set(
            "co",
            call(
                "np.empty",
                vec![pos(name("nv").mul(int(3))), pos(name("np").attr("float32"))],
            ),
        );
        d.expr(
            name("me")
                .attr("vertices")
                .method("foreach_get", vec![pos(s("co")), pos(name("co"))]),
        );
        d.set(
            "key",
            call(
                "np.unique",
                vec![
                    pos(call("np.round", vec![pos(xyz("co")), pos(int(5))])),
                    kw("axis", int(0)),
                    kw("return_inverse", boolean(true)),
                ],
            )
            .at(int(1))
            .method("ravel", vec![]),
        );
        d.set(
            "vn",
            call(
                "np.empty",
                vec![pos(name("nv").mul(int(3))), pos(name("np").attr("float32"))],
            ),
        );
        d.expr(
            name("me")
                .attr("vertex_normals")
                .method("foreach_get", vec![pos(s("vector")), pos(name("vn"))]),
        );
        d.set(
            "acc",
            call(
                "np.zeros",
                vec![pos(tuple(vec![
                    name("key").method("max", vec![]).add(int(1)),
                    int(3),
                ]))],
            ),
        );
        d.expr(call(
            "np.add.at",
            vec![pos(name("acc")), pos(name("key")), pos(xyz("vn"))],
        ));
        d.aug(
            name("acc"),
            "/",
            call(
                "np.maximum",
                vec![
                    pos(call(
                        "np.linalg.norm",
                        vec![pos(name("acc")), kw("axis", int(1))],
                    )),
                    pos(float(1e-9)),
                ],
            )
            .method("reshape", vec![pos(int(-1)), pos(int(1))]),
        );
        d.set(
            "lv",
            call(
                "np.empty",
                vec![pos(name("nl")), pos(name("np").attr("int32"))],
            ),
        );
        d.expr(
            name("me")
                .attr("loops")
                .method("foreach_get", vec![pos(s("vertex_index")), pos(name("lv"))]),
        );
        d.set(
            "t",
            call(
                "np.empty",
                vec![pos(name("nl").mul(int(3))), pos(name("np").attr("float32"))],
            ),
        );
        d.set(
            "n",
            call(
                "np.empty",
                vec![pos(name("nl").mul(int(3))), pos(name("np").attr("float32"))],
            ),
        );
        d.set(
            "sgn",
            call(
                "np.empty",
                vec![pos(name("nl")), pos(name("np").attr("float32"))],
            ),
        );
        d.expr(
            name("me")
                .attr("loops")
                .method("foreach_get", vec![pos(s("tangent")), pos(name("t"))]),
        );
        d.expr(
            name("me")
                .attr("loops")
                .method("foreach_get", vec![pos(s("normal")), pos(name("n"))]),
        );
        d.expr(name("me").attr("loops").method(
            "foreach_get",
            vec![pos(s("bitangent_sign")), pos(name("sgn"))],
        ));
        d.set("t", xyz("t"));
        d.set("n", xyz("n"));
        d.set(
            "b",
            call("np.cross", vec![pos(name("n")), pos(name("t"))])
                .mul(name("sgn").method("reshape", vec![pos(int(-1)), pos(int(1))])),
        );
        d.set("s", name("acc").at(name("key").at(name("lv"))));
        let dot = |v: &str| name(v).mul(name("s")).method("sum", vec![pos(int(1))]);
        d.set(
            "ts",
            call(
                "np.stack",
                vec![pos(list(vec![dot("t"), dot("b"), dot("n")])), pos(int(1))],
            ),
        );
        d.expr(name("me").method("free_tangents", vec![]));
        d.set(
            "at",
            name("me")
                .attr("color_attributes")
                .method("get", vec![pos(s(NORMAL_ATTR))])
                .or(name("me").attr("color_attributes").method(
                    "new",
                    vec![pos(s(NORMAL_ATTR)), pos(s("FLOAT_COLOR")), pos(s("CORNER"))],
                )),
        );
        d.expr(name("at").attr("data").method(
            "foreach_set",
            vec![
                pos(s("color")),
                pos(
                    call(
                        "np.hstack",
                        vec![pos(list(vec![
                            name("ts").mul(float(0.5)).add(float(0.5)),
                            call("np.ones", vec![pos(tuple(vec![name("nl"), int(1)]))]),
                        ]))],
                    )
                    .method("astype", vec![pos(name("np").attr("float32"))])
                    .method("ravel", vec![]),
                ),
            ],
        ));
        d.ret(call(
            "float",
            vec![pos(name("ts").attr("T").at(int(2)).method("min", vec![]))],
        ));
    });
}

/// Materials of the target objects' slots in first-seen order, skipping the outline material.
fn collect_mats(b: &mut Block) {
    b.set("mats", list(vec![]));
    b.for_(name("ob"), name("obs"), |f| {
        f.for_(name("sl"), name("ob").attr("material_slots"), |g| {
            let mat = || name("sl").attr("material");
            g.if_(
                mat()
                    .and(mat().attr("node_tree"))
                    .and(mat().attr("name").ne(s(OUTLINE_MAT)))
                    .and(mat().in_(name("mats")).not()),
                |h| {
                    h.expr(name("mats").method("append", vec![pos(mat())]));
                },
            );
        });
    });
}

/// `--remove`: restores materials, slots, modifiers, normals, view transform and optional Line Art.
fn remove_section(b: &mut Block, o: &Options) {
    b.for_(name("m"), name("mats"), |f| {
        f.expr(call("_remove_mat", vec![pos(name("m"))]));
    });
    b.for_(name("ob"), name("obs"), |f| {
        let data = || name("ob").attr("data");
        f.set(
            "md",
            name("ob")
                .attr("modifiers")
                .method("get", vec![pos(s(OUTLINE_MOD))]),
        );
        f.if_(name("md"), |t| {
            t.expr(
                name("ob")
                    .attr("modifiers")
                    .method("remove", vec![pos(name("md"))]),
            );
        });
        f.set(
            "idx",
            data()
                .attr("materials")
                .method("find", vec![pos(s(OUTLINE_MAT))]),
        );
        f.if_(name("idx").ge(int(0)), |t| {
            t.expr(
                data()
                    .attr("materials")
                    .method("pop", vec![kw("index", name("idx"))]),
            );
        });
        f.set(
            "ca",
            data()
                .attr("color_attributes")
                .method("get", vec![pos(s(NORMAL_ATTR))]),
        );
        f.if_(name("ca"), |t| {
            t.expr(
                data()
                    .attr("color_attributes")
                    .method("remove", vec![pos(name("ca"))]),
            );
        });
    });
    b.if_(s(KEY).in_(name("sc")), |t| {
        t.assign(
            name("sc").attr("view_settings").attr("view_transform"),
            name("sc").at(s(KEY)),
        );
        // `del sc[KEY]`: the statement enum has no `del`; `pop` removes the same ID property.
        t.expr(name("sc").method("pop", vec![pos(s(KEY))]));
    });
    if o.line_art {
        b.set(
            "la",
            name("bpy")
                .attr("data")
                .attr("objects")
                .method("get", vec![pos(s(LINEART))]),
        );
        b.if_(name("la"), |t| {
            t.expr(
                name("bpy")
                    .attr("data")
                    .attr("objects")
                    .method("remove", vec![pos(name("la"))]),
            );
        });
    }
    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
            (
                s("removed"),
                call(
                    "sorted",
                    vec![pos(comp(
                        name("m").attr("name"),
                        name("m"),
                        name("mats"),
                        None,
                    ))],
                ),
            ),
            (
                s("objects"),
                comp(name("ob").attr("name"), name("ob"), name("obs"), None),
            ),
        ]),
    );
}

/// Apply branch: material shading, view transform, outline shell, smooth normals and Line Art.
fn apply_section(b: &mut Block, o: &Options) {
    let scene = o.lighting == Lighting::Scene;
    b.set(
        "sun",
        if scene {
            none()
        } else {
            call(
                "_key_light",
                vec![pos(o.light.as_deref().map_or_else(none, s))],
            )
        },
    );
    b.set("ng", call("build_group", vec![]));
    b.set(
        "vals",
        dict(vec![
            (s("Bands"), float(f64::from(o.bands))),
            (s("Threshold"), float(o.threshold)),
            (s("Softness"), float(o.softness)),
            (s("Shadow Tint"), lin(o.shadow_tint)),
            (s("Rim"), float(o.rim)),
            (s("Specular"), float(o.spec)),
            (s("Scene Lighting"), float(if scene { 1.0 } else { 0.0 })),
        ]),
    );
    b.set(
        "done",
        comp(
            name("m").attr("name"),
            name("m"),
            name("mats"),
            Some(call(
                "_apply_mat",
                vec![
                    pos(name("m")),
                    pos(name("ng")),
                    pos(name("vals")),
                    pos(name("sun")),
                ],
            )),
        ),
    );
    b.if_(s(KEY).in_(name("sc")).not(), |t| {
        t.assign(
            name("sc").at(s(KEY)),
            name("sc").attr("view_settings").attr("view_transform"),
        );
    });
    b.assign(
        name("sc").attr("view_settings").attr("view_transform"),
        s("Standard"),
    );
    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
            (
                s("objects"),
                comp(name("ob").attr("name"), name("ob"), name("obs"), None),
            ),
            (s("materials"), call("sorted", vec![pos(name("done"))])),
            (s("lighting"), s(if scene { "scene" } else { "key" })),
            (s("view_transform"), s("Standard")),
        ]),
    );
    if !scene {
        b.assign(name("_out").at(s("key_light")), name("sun").attr("name"));
    } else {
        b.if_(
            name("sc")
                .attr("render")
                .attr("engine")
                .ne(s("BLENDER_EEVEE")),
            |t| {
                t.assign(
                    name("_out").at(s("warning")),
                    s("lighting=scene needs EEVEE (Shader to RGB is constant in Cycles)"),
                );
            },
        );
    }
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
            name("_out").at(s("warning")),
            s("no material (skipped): ").add(call("str", vec![pos(name("no_mat"))])),
        );
    });
    if o.outline > 0.0 {
        b.set(
            "omat",
            call("_outline_material", vec![pos(lin(o.outline_color))]),
        );
        b.for_(name("ob"), name("obs"), |f| {
            let slots = || name("ob").attr("data").attr("materials");
            f.if_(
                slots().method("find", vec![pos(s(OUTLINE_MAT))]).lt(int(0)),
                |t| {
                    t.expr(slots().method("append", vec![pos(name("omat"))]));
                },
            );
            f.set(
                "md",
                name("ob")
                    .attr("modifiers")
                    .method("get", vec![pos(s(OUTLINE_MOD))])
                    .or(name("ob")
                        .attr("modifiers")
                        .method("new", vec![pos(s(OUTLINE_MOD)), pos(s("SOLIDIFY"))])),
            );
            f.assign(name("md").attr("thickness"), float(o.outline));
            f.assign(name("md").attr("offset"), float(1.0));
            f.assign(name("md").attr("use_flip_normals"), boolean(true));
            f.assign(name("md").attr("use_rim"), boolean(false));
            f.assign(name("md").attr("use_quality_normals"), boolean(true));
            f.assign(
                name("md").attr("material_offset"),
                slots().method("find", vec![pos(s(OUTLINE_MAT))]),
            );
            if let Some(group) = o.outline_group.as_deref().filter(|g| !g.is_empty()) {
                f.assign(
                    name("md").attr("vertex_group"),
                    ternary(
                        s(group).in_(name("ob").attr("vertex_groups")),
                        s(group),
                        s(""),
                    ),
                );
            }
        });
        b.assign(
            name("_out").at(s("outline")),
            dict(vec![
                (s("modifier"), s(OUTLINE_MOD)),
                (s("thickness_m"), float(o.outline)),
            ]),
        );
    }
    if o.smooth_normals {
        b.set("_on", dict(vec![]));
        b.for_(name("ob"), name("obs"), |f| {
            f.assign(
                name("_on").at(name("ob").attr("name")),
                dict(vec![
                    (s("attribute"), s(NORMAL_ATTR)),
                    (
                        s("min_z"),
                        call(
                            "round",
                            vec![
                                pos(call("smooth_outline_normals", vec![pos(name("ob"))])),
                                pos(int(3)),
                            ],
                        ),
                    ),
                ]),
            );
        });
        b.assign(name("_out").at(s("outline_normals")), name("_on"));
    }
    if o.line_art {
        b.assign(
            name("_out").at(s("line_art")),
            call(
                "_line_art",
                vec![pos(float(o.line_radius)), pos(lin(o.outline_color))],
            ),
        );
        b.if_(name("sc").attr("camera").identical_none(), |t| {
            t.assign(
                name("_out").at(s("warning")),
                s("Line Art needs a scene camera"),
            );
        });
    }
}

/// The Blender program: helpers inlined, the result dict emitted last.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.push(Stmt::Import("numpy".to_owned(), Some("np".to_owned())));
    helpers::object_mode(&mut b);
    def_build_group(&mut b);
    def_node(&mut b);
    def_outline_material(&mut b);
    def_key_light(&mut b);
    def_drive_light(&mut b);
    def_apply_mat(&mut b);
    def_remove_mat(&mut b);
    def_smooth_normals(&mut b);
    def_line_art(&mut b);
    b.set("sc", name("bpy").attr("context").attr("scene"));
    helpers::select_objects(&mut b, "obs", &o.objects, &["MESH"]);
    collect_mats(&mut b);
    if o.remove {
        remove_section(&mut b, o);
    } else {
        apply_section(&mut b, o);
    }
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("_out").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("_out"))]));
    b
}

/// `toon-setup` entry: runs the Blender program, optionally on a `.blend` file.
pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    blender::execute(program(o), blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    fn opts() -> Options {
        Options {
            objects: vec![],
            bands: 2,
            shadow_tint: [0.6, 0.55, 0.75],
            threshold: 0.0,
            softness: 0.02,
            rim: 0.0,
            spec: 0.0,
            lighting: Lighting::Key,
            light: None,
            outline: 0.004,
            outline_color: [0.05, 0.04, 0.06],
            outline_group: None,
            smooth_normals: false,
            line_art: false,
            line_radius: 0.002,
            remove: false,
            save: None,
        }
    }

    #[test]
    fn key_lighting_drives_from_the_default_sun() {
        let src = render(&program(&opts()));
        assert!(src.contains("sun = _key_light(None)"));
    }

    #[test]
    fn scene_lighting_skips_the_key_sun_and_warns_outside_eevee() {
        let src = render(&program(&Options {
            lighting: Lighting::Scene,
            ..opts()
        }));
        assert!(src.contains("sun = None"));
        assert!(!src.contains("sun.name"));
        assert!(src.contains("BLENDER_EEVEE"));
    }

    #[test]
    fn remove_restores_without_rebuilding_the_look() {
        let src = render(&program(&Options {
            remove: true,
            ..opts()
        }));
        assert!(src.contains("_remove_mat(m)"));
        assert!(!src.contains("ng = build_group()"));
    }

    #[test]
    fn zero_outline_adds_no_solidify_shell() {
        let src = render(&program(&Options {
            outline: 0.0,
            ..opts()
        }));
        assert!(!src.contains("SOLIDIFY"));
    }

    #[test]
    fn node_group_name_is_a_string_literal() {
        let src = render(&program(&opts()));
        assert!(src.contains("node_groups.get('NPR_Toon')"));
        assert!(!src.contains("node_groups.get(GROUP)"));
    }

    #[test]
    fn smooth_normals_are_opt_in() {
        let off = render(&program(&opts()));
        assert!(!off.contains("_out['outline_normals']"));
        let on = render(&program(&Options {
            smooth_normals: true,
            ..opts()
        }));
        assert!(on.contains("_out['outline_normals'] = _on"));
        assert!(on.contains("import numpy as np"));
    }
}
