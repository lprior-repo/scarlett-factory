//! Hair grooming: a surface becomes live hair curves (Generate, Interpolate, Clump, Curl, Droop,
//! Noise and Profile modifiers from Blender's bundled hair assets), or a groom becomes game hair
//! cards (ribbons along well-spaced strands plus a Cycles-rendered color / root-tip / ID atlas).
//! Argument handling is native Rust; the Blender work is emitted at runtime as `bpy` calls.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s, ternary,
    tuple,
};

/// Blender's bundled hair node-group assets, loaded on demand from `procedural_hair_node_assets.blend`.
const ASSETS: &[&str] = &[
    "Generate Hair Curves",
    "Interpolate Hair Curves",
    "Clump Hair Curves",
    "Curl Hair Curves",
    "Displace Hair Curves",
    "Shrinkwrap Hair Curves",
    "Hair Curves Noise",
    "Set Hair Curve Profile",
];

/// Atlas base color (`color` default of `render_atlas`), linear RGB.
const ATLAS_COLOR: [f64; 3] = [0.12, 0.07, 0.04];

#[derive(Debug, Clone)]
pub struct Options {
    pub surface: Option<String>,
    pub cards: Option<String>,
    pub mask: Option<String>,
    pub density: f64,
    pub children: f64,
    pub viewport: f64,
    pub length: f64,
    pub points: i64,
    pub clump: f64,
    pub curl: f64,
    pub droop: f64,
    pub noise: f64,
    pub radius: f64,
    pub melanin: f64,
    pub redness: f64,
    pub roughness: f64,
    pub seed: i64,
    pub name: String,
    pub card_count: i64,
    pub card_width: f64,
    pub atlas_columns: i64,
    pub atlas_res: i64,
    pub out: String,
    pub save: Option<String>,
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    let prog = match (&o.surface, &o.cards) {
        (Some(surface), _) => groom_program(o, surface),
        (None, Some(cards)) => cards_program(o, cards),
        (None, None) => bail!("give --surface (groom) or --cards HAIR_OBJECT"),
    };
    blender::execute(prog, blend)
}

fn bpy_data(kind: &str) -> Expr {
    name("bpy").attr("data").attr(kind)
}

fn sl(lo: Option<Expr>, hi: Option<Expr>) -> Expr {
    Expr::Slice(lo.map(Box::new), hi.map(Box::new))
}

fn kwd(pairs: Vec<(&str, Expr)>) -> Expr {
    dict(pairs.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn vec3(x: Expr, y: Expr, z: Expr) -> Expr {
    tuple(vec![x, y, z])
}

/// `ids` map from interface socket name (and `name:type`) to identifier, for `ob` inputs.
fn interface_ids(b: &mut Block, var: &str, group: Expr) {
    b.set(var, dict(vec![]));
    b.for_(name("i"), group.attr("interface").attr("items_tree"), |t| {
        t.if_(
            call(
                "getattr",
                vec![pos(name("i")), pos(s("in_out")), pos(s(""))],
            )
            .eq(s("INPUT")),
            |u| {
                u.expr(name(var).method(
                    "setdefault",
                    vec![
                        pos(name("i").attr("name")),
                        pos(name("i").attr("identifier")),
                    ],
                ));
                u.assign(
                    name(var).at(name("i")
                        .attr("name")
                        .add(s(":"))
                        .add(name("i").attr("socket_type").slice(Some(int(10)), None))),
                    name("i").attr("identifier"),
                );
            },
        );
    });
}

/// Helpers shared by both programs, emitted as `def`s.
fn def_common(b: &mut Block) {
    b.import("os");
    b.import("random");
    b.import("numpy as np");
    b.import_from("mathutils", &["Vector"]);
    b.set("_ASSETS", list(ASSETS.iter().map(|a| s(a)).collect()));

    b.def("_assets", &[], |d| {
        d.set(
            "_path",
            name("os").attr("path").method(
                "join",
                vec![
                    pos(name("bpy")
                        .attr("utils")
                        .method("system_resource", vec![pos(s("DATAFILES"))])),
                    pos(s("assets")),
                    pos(s("nodes")),
                    pos(s("procedural_hair_node_assets.blend")),
                ],
            ),
        );
        d.set(
            "_need",
            comp(
                name("n"),
                name("n"),
                name("_ASSETS"),
                Some(name("n").in_(bpy_data("node_groups")).not()),
            ),
        );
        d.if_(name("_need"), |t| {
            t.with_(
                name("bpy")
                    .attr("data")
                    .attr("libraries")
                    .method("load", vec![pos(name("_path")), kw("link", boolean(false))]),
                Some(tuple(vec![name("_src"), name("_dst")])),
                |w| {
                    w.assign(name("_dst").attr("node_groups"), name("_need"));
                },
            );
        });
        d.set("_g", dict(vec![]));
        d.for_(name("n"), name("_ASSETS"), |t| {
            t.assign(
                name("_g").at(name("n")),
                bpy_data("node_groups").at(name("n")),
            );
        });
        d.ret(name("_g"));
    });

    b.def("_modifier", &["ob", "group", "vals"], |d| {
        d.set(
            "md",
            name("ob")
                .attr("modifiers")
                .method("get", vec![pos(name("group").attr("name"))])
                .or(name("ob").attr("modifiers").method(
                    "new",
                    vec![pos(name("group").attr("name")), pos(s("NODES"))],
                )),
        );
        d.assign(name("md").attr("node_group"), name("group"));
        interface_ids(d, "ids", name("group"));
        d.for_(
            tuple(vec![name("k"), name("v")]),
            name("vals").method("items", vec![]),
            |t| {
                t.set(
                    "sock",
                    call(
                        "getattr",
                        vec![
                            pos(name("md").attr("properties").attr("inputs")),
                            pos(name("ids").at(name("k"))),
                        ],
                    ),
                );
                t.if_else(
                    call("isinstance", vec![pos(name("v")), pos(name("tuple"))])
                        .and(name("v").at(int(0)).eq(s("ATTR"))),
                    |a| {
                        a.assign(
                            tuple(vec![
                                name("sock").attr("type"),
                                name("sock").attr("attribute_name"),
                            ]),
                            tuple(vec![s("ATTRIBUTE"), name("v").at(int(1))]),
                        );
                    },
                    |e| {
                        e.assign(name("sock").attr("value"), name("v"));
                    },
                );
            },
        );
        d.ret(name("md"));
    });

    b.def(
        "_hair_material",
        &["name_", "melanin", "redness", "roughness"],
        |d| {
            d.set(
                "mat",
                bpy_data("materials")
                    .method("get", vec![pos(name("name_"))])
                    .or(bpy_data("materials").method("new", vec![pos(name("name_"))])),
            );
            d.set("nt", name("mat").attr("node_tree"));
            d.expr(name("nt").attr("nodes").method("clear", vec![]));
            d.set(
                "out",
                name("nt")
                    .attr("nodes")
                    .method("new", vec![pos(s("ShaderNodeOutputMaterial"))]),
            );
            d.set(
                "h",
                name("nt")
                    .attr("nodes")
                    .method("new", vec![pos(s("ShaderNodeBsdfHairPrincipled"))]),
            );
            d.assign(
                tuple(vec![
                    name("h").attr("model"),
                    name("h").attr("parametrization"),
                ]),
                tuple(vec![s("CHIANG"), s("MELANIN")]),
            );
            d.assign(
                name("h")
                    .attr("inputs")
                    .at(s("Melanin"))
                    .attr("default_value"),
                name("melanin"),
            );
            d.assign(
                name("h")
                    .attr("inputs")
                    .at(s("Melanin Redness"))
                    .attr("default_value"),
                name("redness"),
            );
            d.assign(
                name("h")
                    .attr("inputs")
                    .at(s("Roughness"))
                    .attr("default_value"),
                name("roughness"),
            );
            d.assign(
                name("h")
                    .attr("inputs")
                    .at(s("Radial Roughness"))
                    .attr("default_value"),
                float(0.3),
            );
            d.expr(name("nt").attr("links").method(
                "new",
                vec![
                    pos(name("h").attr("outputs").at(int(0))),
                    pos(name("out").attr("inputs").at(s("Surface"))),
                ],
            ));
            d.ret(name("mat"));
        },
    );

    b.def("_evaluated", &["hair"], |d| {
        d.set(
            "ev",
            name("hair")
                .method(
                    "evaluated_get",
                    vec![pos(name("bpy")
                        .attr("context")
                        .method("evaluated_depsgraph_get", vec![]))],
                )
                .attr("data"),
        );
        d.set("n", call("len", vec![pos(name("ev").attr("points"))]));
        d.set(
            "pos_",
            name("np").method(
                "empty",
                vec![pos(name("n").mul(int(3))), pos(name("np").attr("float32"))],
            ),
        );
        d.expr(
            name("ev")
                .attr("attributes")
                .at(s("position"))
                .attr("data")
                .method("foreach_get", vec![pos(s("vector")), pos(name("pos_"))]),
        );
        d.set(
            "off",
            name("np").method(
                "empty",
                vec![
                    pos(call("len", vec![pos(name("ev").attr("curves"))]).add(int(1))),
                    pos(name("np").attr("int32")),
                ],
            ),
        );
        d.expr(
            name("ev")
                .attr("curve_offset_data")
                .method("foreach_get", vec![pos(s("value")), pos(name("off"))]),
        );
        d.set(
            "mw",
            name("np").method(
                "array",
                vec![
                    pos(name("hair").attr("matrix_world")),
                    pos(name("np").attr("float32")),
                ],
            ),
        );
        d.ret(tuple(vec![
            name("pos_")
                .method("reshape", vec![pos(int(-1)), pos(int(3))])
                .bin(
                    "@",
                    name("mw")
                        .at(tuple(vec![sl(None, Some(int(3))), sl(None, Some(int(3)))]))
                        .attr("T"),
                )
                .add(name("mw").at(tuple(vec![sl(None, Some(int(3))), int(3)]))),
            name("off"),
        ]));
    });

    b.def("_spaced", &["roots", "k", "rng"], |d| {
        d.set(
            "k",
            call(
                "min",
                vec![pos(name("k")), pos(call("len", vec![pos(name("roots"))]))],
            ),
        );
        d.set(
            "pick",
            list(vec![name("rng").method(
                "randrange",
                vec![pos(call("len", vec![pos(name("roots"))]))],
            )]),
        );
        d.set(
            "d",
            name("np").attr("linalg").method(
                "norm",
                vec![
                    pos(name("roots").sub(name("roots").at(name("pick").at(int(0))))),
                    kw("axis", int(1)),
                ],
            ),
        );
        d.for_(
            name("_"),
            call("range", vec![pos(name("k").sub(int(1)))]),
            |t| {
                t.set(
                    "i",
                    call("int", vec![pos(name("d").method("argmax", vec![]))]),
                );
                t.expr(name("pick").method("append", vec![pos(name("i"))]));
                t.assign(
                    name("d"),
                    name("np").method(
                        "minimum",
                        vec![
                            pos(name("d")),
                            pos(name("np").attr("linalg").method(
                                "norm",
                                vec![
                                    pos(name("roots").sub(name("roots").at(name("i")))),
                                    kw("axis", int(1)),
                                ],
                            )),
                        ],
                    ),
                );
            },
        );
        d.ret(name("pick"));
    });

    b.def("curve_stats", &["hair", "surf"], |d| {
        d.assign(
            tuple(vec![name("pos_"), name("off")]),
            call("_evaluated", vec![pos(name("hair"))]),
        );
        d.if_(call("len", vec![pos(name("off"))]).lt(int(2)), |t| {
            t.ret(dict(vec![(s("curves"), int(0))]));
        });
        d.set(
            "roots",
            name("pos_").at(name("off").slice(None, Some(int(1).neg()))),
        );
        d.set(
            "tips",
            name("pos_").at(name("off").slice(Some(int(1)), None).sub(int(1))),
        );
        d.set(
            "seg",
            name("np").attr("linalg").method(
                "norm",
                vec![
                    pos(name("np").method("diff", vec![pos(name("pos_")), kw("axis", int(0))])),
                    kw("axis", int(1)),
                ],
            ),
        );
        d.set(
            "lens",
            name("np").method(
                "array",
                vec![pos(comp(
                    name("seg")
                        .at(sl(Some(name("a")), Some(name("b").sub(int(1)))))
                        .method("sum", vec![]),
                    tuple(vec![name("a"), name("b")]),
                    call(
                        "zip",
                        vec![
                            pos(name("off").slice(None, Some(int(1).neg()))),
                            pos(name("off").slice(Some(int(1)), None)),
                        ],
                    ),
                    None,
                ))],
            ),
        );
        d.set(
            "sinv",
            name("surf").attr("matrix_world").method("inverted", vec![]),
        );
        d.set(
            "sev",
            name("surf").method(
                "evaluated_get",
                vec![pos(name("bpy")
                    .attr("context")
                    .method("evaluated_depsgraph_get", vec![]))],
            ),
        );
        d.set(
            "gap",
            call(
                "max",
                vec![pos(comp(
                    name("surf")
                        .attr("matrix_world")
                        .bin(
                            "@",
                            name("sev")
                                .method(
                                    "closest_point_on_mesh",
                                    vec![pos(
                                        name("sinv").bin("@", call("Vector", vec![pos(name("r"))]))
                                    )],
                                )
                                .at(int(1)),
                        )
                        .sub(call("Vector", vec![pos(name("r"))]))
                        .attr("length"),
                    name("r"),
                    name("roots").at(call(
                        "slice",
                        vec![
                            pos(none()),
                            pos(none()),
                            pos(call(
                                "max",
                                vec![
                                    pos(int(1)),
                                    pos(call("len", vec![pos(name("roots"))]).floordiv(int(400))),
                                ],
                            )),
                        ],
                    )),
                    None,
                ))],
            ),
        );
        d.ret(kwd(vec![
            (
                "curves",
                call(
                    "int",
                    vec![pos(call("len", vec![pos(name("off"))]).sub(int(1)))],
                ),
            ),
            (
                "points",
                call("int", vec![pos(call("len", vec![pos(name("pos_"))]))]),
            ),
            (
                "length_mean_m",
                call(
                    "round",
                    vec![
                        pos(call(
                            "float",
                            vec![pos(name("lens").method("mean", vec![]))],
                        )),
                        pos(int(4)),
                    ],
                ),
            ),
            (
                "root_gap_max_m",
                call("round", vec![pos(name("gap")), pos(int(5))]),
            ),
            (
                "tip_z_mean",
                call(
                    "round",
                    vec![
                        pos(call(
                            "float",
                            vec![pos(name("tips")
                                .at(tuple(vec![sl(None, None), int(2)]))
                                .method("mean", vec![]))],
                        )),
                        pos(int(4)),
                    ],
                ),
            ),
        ]));
    });

    b.def("_node", &["tree", "type_"], |d| {
        d.ret(call(
            "next",
            vec![
                pos(call(
                    "iter",
                    vec![pos(comp(
                        name("n"),
                        name("n"),
                        name("tree").attr("nodes"),
                        Some(name("n").attr("type").eq(name("type_"))),
                    ))],
                )),
                pos(none()),
            ],
        ));
    });

    b.def(
        "build_cards",
        &["hair", "count", "width", "columns", "seed"],
        |d| {
            d.set("surf", name("hair").attr("data").attr("surface"));
            d.assign(
                tuple(vec![name("pos_"), name("off")]),
                call("_evaluated", vec![pos(name("hair"))]),
            );
            d.set(
                "roots",
                name("pos_").at(name("off").slice(None, Some(int(1).neg()))),
            );
            d.set(
                "rng",
                name("random").method("Random", vec![pos(name("seed"))]),
            );
            d.set(
                "idx",
                call(
                    "_spaced",
                    vec![pos(name("roots")), pos(name("count")), pos(name("rng"))],
                ),
            );
            d.set(
                "sev",
                ternary(
                    name("surf"),
                    name("surf").method(
                        "evaluated_get",
                        vec![pos(name("bpy")
                            .attr("context")
                            .method("evaluated_depsgraph_get", vec![]))],
                    ),
                    none(),
                ),
            );
            d.set("verts", list(vec![]));
            d.set("faces", list(vec![]));
            d.set("uvs", list(vec![]));
            d.for_(
                tuple(vec![name("c"), name("ci")]),
                call("enumerate", vec![pos(name("idx"))]),
                |t| {
                    t.set(
                        "p",
                        name("pos_").at(sl(
                            Some(name("off").at(name("ci"))),
                            Some(name("off").at(name("ci").add(int(1)))),
                        )),
                    );
                    t.if_(call("len", vec![pos(name("p"))]).ge(int(2)), |u| {
                        u.set(
                            "nrm",
                            call("Vector", vec![pos(tuple(vec![int(0), int(0), int(1)]))]),
                        );
                        u.if_(name("sev").not_identical_none(), |v| {
                            v.set(
                                "sinv",
                                name("surf").attr("matrix_world").method("inverted", vec![]),
                            );
                            let closest = name("sev").method(
                                "closest_point_on_mesh",
                                vec![pos(name("sinv")
                                    .bin("@", call("Vector", vec![pos(name("p").at(int(0)))])))],
                            );
                            v.set(
                                "nrm",
                                name("surf")
                                    .attr("matrix_world")
                                    .method("to_3x3", vec![])
                                    .bin("@", closest.at(int(2)))
                                    .method("normalized", vec![]),
                            );
                        });
                        u.set("col", name("c").modulo(name("columns")));
                        u.set("u0", name("col").div(name("columns")));
                        u.set("u1", name("col").add(int(1)).div(name("columns")));
                        u.set("base", call("len", vec![pos(name("verts"))]));
                        u.set("n", call("len", vec![pos(name("p"))]));
                        u.for_(name("j"), call("range", vec![pos(name("n"))]), |q| {
                            let mn = call(
                                "min",
                                vec![pos(name("j").add(int(1))), pos(name("n").sub(int(1)))],
                            );
                            let mx = call("max", vec![pos(name("j").sub(int(1))), pos(int(0))]);
                            q.set(
                                "t",
                                call("Vector", vec![pos(name("p").at(mn).sub(name("p").at(mx)))])
                                    .method("normalized", vec![]),
                            );
                            q.set("side", name("t").method("cross", vec![pos(name("nrm"))]));
                            q.if_(name("side").attr("length").lt(float(1e-6)), |w| {
                                w.assign(name("side"), name("t").method("orthogonal", vec![]));
                            });
                            q.expr(name("side").method("normalize", vec![]));
                            q.set(
                                "w",
                                name("width").mul(float(0.5)).mul(
                                    float(1.0)
                                        .sub(float(0.7).mul(name("j")).div(name("n").sub(int(1)))),
                                ),
                            );
                            q.aug(
                                name("verts"),
                                "+",
                                list(vec![
                                    call("Vector", vec![pos(name("p").at(name("j")))])
                                        .sub(name("side").mul(name("w"))),
                                    call("Vector", vec![pos(name("p").at(name("j")))])
                                        .add(name("side").mul(name("w"))),
                                ]),
                            );
                            q.set("v", name("j").div(name("n").sub(int(1))));
                            q.aug(
                                name("uvs"),
                                "+",
                                list(vec![
                                    tuple(vec![name("u0"), name("v")]),
                                    tuple(vec![name("u1"), name("v")]),
                                ]),
                            );
                        });
                        u.for_(
                            name("j"),
                            call("range", vec![pos(name("n").sub(int(1)))]),
                            |q| {
                                q.set("a", name("base").add(int(2).mul(name("j"))));
                                q.expr(name("faces").method(
                                    "append",
                                    vec![pos(tuple(vec![
                                        name("a"),
                                        name("a").add(int(1)),
                                        name("a").add(int(3)),
                                        name("a").add(int(2)),
                                    ]))],
                                ));
                            },
                        );
                    });
                },
            );
            d.set(
                "me",
                name("bpy")
                    .attr("data")
                    .attr("meshes")
                    .method("new", vec![pos(name("hair").attr("name").add(s("_Cards")))]),
            );
            d.expr(name("me").method(
                "from_pydata",
                vec![
                    pos(comp(
                        call("tuple", vec![pos(name("v"))]),
                        name("v"),
                        name("verts"),
                        None,
                    )),
                    pos(list(vec![])),
                    pos(name("faces")),
                ],
            ));
            d.set(
                "uv",
                name("me")
                    .attr("uv_layers")
                    .method("new", vec![kw("name", s("UVMap"))]),
            );
            d.set(
                "loop_v",
                name("np").method(
                    "empty",
                    vec![
                        pos(call("len", vec![pos(name("me").attr("loops"))])),
                        pos(name("np").attr("int32")),
                    ],
                ),
            );
            d.expr(name("me").attr("loops").method(
                "foreach_get",
                vec![pos(s("vertex_index")), pos(name("loop_v"))],
            ));
            d.expr(name("uv").attr("uv").method(
                "foreach_set",
                vec![
                        pos(s("vector")),
                        pos(name("np")
                            .method(
                                "array",
                                vec![pos(name("uvs")), pos(name("np").attr("float32"))],
                            )
                            .at(name("loop_v"))
                            .method("ravel", vec![])),
                    ],
            ));
            d.set(
                "ob",
                name("bpy")
                    .attr("data")
                    .attr("objects")
                    .method("get", vec![pos(name("me").attr("name"))]),
            );
            d.if_else(
                name("ob").identical_none(),
                |t| {
                    t.assign(
                        name("ob"),
                        name("bpy")
                            .attr("data")
                            .attr("objects")
                            .method("new", vec![pos(name("me").attr("name")), pos(name("me"))]),
                    );
                    t.expr(
                        name("bpy")
                            .attr("context")
                            .attr("scene")
                            .attr("collection")
                            .attr("objects")
                            .method("link", vec![pos(name("ob"))]),
                    );
                },
                |e| {
                    e.assign(name("ob").attr("data"), name("me"));
                },
            );
            d.ret(tuple(vec![
                name("ob"),
                call("len", vec![pos(name("idx"))]),
                call("len", vec![pos(name("faces"))]),
            ]));
        },
    );

    b.def(
        "render_atlas",
        &["name", "columns", "res", "out", "seed"],
        |d| {
            d.set(
                "rng",
                name("np")
                    .attr("random")
                    .method("default_rng", vec![pos(name("seed"))]),
            );
            d.set(
                "src",
                ternary(
                    name("bpy").attr("context").attr("window"),
                    name("bpy").attr("context").attr("window").attr("scene"),
                    name("bpy").attr("context").attr("scene"),
                ),
            );
            d.set(
                "sc",
                bpy_data("scenes").method("new", vec![pos(s("HairAtlas"))]),
            );
            d.set(
                "curves",
                bpy_data("hair_curves").method("new", vec![pos(s("HairAtlas"))]),
            );
            d.expr(name("curves").method(
                "add_curves",
                vec![pos(list(vec![int(16)]).mul(int(40).mul(name("columns"))))],
            ));
            d.set(
                "P",
                name("np").method(
                    "zeros",
                    vec![
                        pos(tuple(vec![int(40).mul(name("columns")), int(16), int(3)])),
                        pos(name("np").attr("float32")),
                    ],
                ),
            );
            d.for_(name("c"), call("range", vec![pos(name("columns"))]), |t| {
                t.set("cx", name("c").add(float(0.5)).div(name("columns")));
                t.for_(name("s"), call("range", vec![pos(int(40))]), |u| {
                    u.set("k", name("c").mul(int(40)).add(name("s")));
                    u.set(
                        "x0",
                        name("cx").add(
                            name("rng")
                                .method("uniform", vec![pos(float(-0.38)), pos(float(0.38))])
                                .div(name("columns")),
                        ),
                    );
                    u.set(
                        "ln",
                        name("rng").method("uniform", vec![pos(float(0.82)), pos(float(0.98))]),
                    );
                    u.set(
                        "t",
                        name("np").method("linspace", vec![pos(int(0)), pos(int(1)), pos(int(16))]),
                    );
                    let phase = name("t")
                        .mul(name("rng").method("uniform", vec![pos(int(4)), pos(int(9))]))
                        .add(
                            name("rng")
                                .method("uniform", vec![pos(int(0)), pos(float(628.0 / 100.0))]),
                        );
                    u.set(
                        "wave",
                        float(0.04)
                            .div(name("columns"))
                            .mul(name("np").method("sin", vec![pos(phase)])),
                    );
                    u.set(
                        "pinch",
                        name("cx")
                            .sub(name("x0"))
                            .mul(name("t").pow(float(1.5)))
                            .mul(float(0.6)),
                    );
                    u.assign(
                        name("P").at(tuple(vec![name("k"), sl(None, None), int(0)])),
                        name("x0").add(name("wave")).add(name("pinch")),
                    );
                    u.assign(
                        name("P").at(tuple(vec![name("k"), sl(None, None), int(2)])),
                        float(0.01).add(name("t").mul(name("ln"))),
                    );
                });
            });
            d.expr(
                name("curves")
                    .attr("attributes")
                    .at(s("position"))
                    .attr("data")
                    .method(
                        "foreach_set",
                        vec![pos(s("vector")), pos(name("P").method("ravel", vec![]))],
                    ),
            );
            d.set(
                "rad",
                name("curves")
                    .attr("attributes")
                    .method("get", vec![pos(s("radius"))])
                    .or(name("curves").attr("attributes").method(
                        "new",
                        vec![pos(s("radius")), pos(s("FLOAT")), pos(s("POINT"))],
                    )),
            );
            d.expr(name("rad").attr("data").method(
                "foreach_set",
                vec![
                    pos(s("value")),
                    pos(name("np").method(
                        "full",
                        vec![
                            pos(int(40).mul(name("columns")).mul(int(16))),
                            pos(float(0.6).div(name("res"))),
                            pos(name("np").attr("float32")),
                        ],
                    )),
                ],
            ));
            d.set(
                "ob",
                bpy_data("objects").method("new", vec![pos(s("HairAtlas")), pos(name("curves"))]),
            );
            d.expr(
                name("sc")
                    .attr("collection")
                    .attr("objects")
                    .method("link", vec![pos(name("ob"))]),
            );
            d.set(
                "cam",
                bpy_data("objects").method(
                    "new",
                    vec![
                        pos(s("AtlasCam")),
                        pos(bpy_data("cameras").method("new", vec![pos(s("AtlasCam"))])),
                    ],
                ),
            );
            d.expr(
                name("sc")
                    .attr("collection")
                    .attr("objects")
                    .method("link", vec![pos(name("cam"))]),
            );
            d.assign(
                tuple(vec![
                    name("cam").attr("data").attr("type"),
                    name("cam").attr("data").attr("ortho_scale"),
                ]),
                tuple(vec![s("ORTHO"), float(1.0)]),
            );
            d.assign(
                tuple(vec![
                    name("cam").attr("location"),
                    name("cam").attr("rotation_euler"),
                ]),
                tuple(vec![
                    tuple(vec![float(0.5), float(-2.0), float(0.5)]),
                    tuple(vec![name("np").attr("pi").div(int(2)), int(0), int(0)]),
                ]),
            );
            d.assign(name("sc").attr("camera"), name("cam"));
            d.assign(name("sc").attr("render").attr("engine"), s("CYCLES"));
            d.assign(
                tuple(vec![
                    name("sc").attr("cycles").attr("samples"),
                    name("sc").attr("cycles").attr("device"),
                ]),
                tuple(vec![int(16), s("CPU")]),
            );
            d.assign(name("sc").attr("render").attr("resolution_x"), name("res"));
            d.assign(name("sc").attr("render").attr("resolution_y"), name("res"));
            d.assign(
                name("sc").attr("render").attr("film_transparent"),
                boolean(true),
            );
            d.assign(
                tuple(vec![
                    name("sc")
                        .attr("render")
                        .attr("image_settings")
                        .attr("file_format"),
                    name("sc")
                        .attr("render")
                        .attr("image_settings")
                        .attr("color_mode"),
                ]),
                tuple(vec![s("PNG"), s("RGBA")]),
            );
            d.set(
                "mat",
                bpy_data("materials").method("new", vec![pos(s("HairAtlas_Emit"))]),
            );
            d.set("nt", name("mat").attr("node_tree"));
            d.expr(name("nt").attr("nodes").method("clear", vec![]));
            d.assign(
                tuple(vec![name("o"), name("em"), name("info")]),
                comp(
                    name("nt").attr("nodes").method("new", vec![pos(name("t"))]),
                    name("t"),
                    tuple(vec![
                        s("ShaderNodeOutputMaterial"),
                        s("ShaderNodeEmission"),
                        s("ShaderNodeHairInfo"),
                    ]),
                    None,
                ),
            );
            d.expr(name("nt").attr("links").method(
                "new",
                vec![
                    pos(name("em").attr("outputs").at(int(0))),
                    pos(name("o").attr("inputs").at(s("Surface"))),
                ],
            ));
            d.expr(
                name("curves")
                    .attr("materials")
                    .method("append", vec![pos(name("mat"))]),
            );
            d.set(
                "out_dir",
                name("bpy")
                    .attr("path")
                    .method("abspath", vec![pos(name("out"))]),
            );
            d.expr(name("os").method(
                "makedirs",
                vec![pos(name("out_dir")), kw("exist_ok", boolean(true))],
            ));
            d.set("paths", dict(vec![]));
            d.for_(
                tuple(vec![name("key"), name("setup")]),
                tuple(vec![
                    tuple(vec![s("BC"), s("color")]),
                    tuple(vec![s("RootTip"), s("Intercept")]),
                    tuple(vec![s("ID"), s("Random")]),
                ]),
                |t| {
                    t.for_(
                        name("lk"),
                        call(
                            "list",
                            vec![pos(name("em").attr("inputs").at(s("Color")).attr("links"))],
                        ),
                        |u| {
                            u.expr(
                                name("nt")
                                    .attr("links")
                                    .method("remove", vec![pos(name("lk"))]),
                            );
                        },
                    );
                    t.if_else(
                        name("setup").eq(s("color")),
                        |u| {
                            u.set(
                                "mix",
                                name("nt")
                                    .attr("nodes")
                                    .method("get", vec![pos(s("rootdark"))])
                                    .or(name("nt")
                                        .attr("nodes")
                                        .method("new", vec![pos(s("ShaderNodeMix"))])),
                            );
                            u.assign(
                                tuple(vec![
                                    name("mix").attr("name"),
                                    name("mix").attr("data_type"),
                                ]),
                                tuple(vec![s("rootdark"), s("RGBA")]),
                            );
                            u.assign(
                                name("mix").attr("inputs").at(int(6)).attr("default_value"),
                                tuple(vec![
                                    float(ATLAS_COLOR[0] * 0.45),
                                    float(ATLAS_COLOR[1] * 0.45),
                                    float(ATLAS_COLOR[2] * 0.45),
                                    int(1),
                                ]),
                            );
                            u.assign(
                                name("mix").attr("inputs").at(int(7)).attr("default_value"),
                                tuple(vec![
                                    float(ATLAS_COLOR[0]),
                                    float(ATLAS_COLOR[1]),
                                    float(ATLAS_COLOR[2]),
                                    int(1),
                                ]),
                            );
                            u.expr(name("nt").attr("links").method(
                                "new",
                                vec![
                                    pos(name("info").attr("outputs").at(s("Intercept"))),
                                    pos(name("mix").attr("inputs").at(int(0))),
                                ],
                            ));
                            u.expr(name("nt").attr("links").method(
                                "new",
                                vec![
                                    pos(name("mix").attr("outputs").at(int(2))),
                                    pos(name("em").attr("inputs").at(s("Color"))),
                                ],
                            ));
                        },
                        |u| {
                            u.expr(name("nt").attr("links").method(
                                "new",
                                vec![
                                    pos(name("info").attr("outputs").at(name("setup"))),
                                    pos(name("em").attr("inputs").at(s("Color"))),
                                ],
                            ));
                        },
                    );
                    t.assign(
                        name("sc").attr("view_settings").attr("view_transform"),
                        ternary(name("key").eq(s("BC")), s("Standard"), s("Raw")),
                    );
                    t.assign(
                        name("sc").attr("render").attr("filepath"),
                        name("os").attr("path").method(
                            "join",
                            vec![
                                pos(name("out_dir")),
                                pos(s("T_")
                                    .add(name("name"))
                                    .add(s("_"))
                                    .add(name("key"))
                                    .add(s(".png"))),
                            ],
                        ),
                    );
                    t.with_(
                        name("bpy")
                            .attr("context")
                            .method("temp_override", vec![kw("scene", name("sc"))]),
                        None,
                        |w| {
                            w.expr(name("bpy").attr("ops").attr("render").method(
                                "render",
                                vec![
                                    kw("write_still", boolean(true)),
                                    kw("scene", name("sc").attr("name")),
                                ],
                            ));
                        },
                    );
                    t.assign(
                        name("paths").at(name("key")),
                        name("sc").attr("render").attr("filepath"),
                    );
                },
            );
            d.for_(name("d"), tuple(vec![name("ob"), name("cam")]), |t| {
                t.expr(bpy_data("objects").method("remove", vec![pos(name("d"))]));
            });
            d.expr(bpy_data("scenes").method("remove", vec![pos(name("sc"))]));
            d.if_(name("bpy").attr("context").attr("window"), |t| {
                t.assign(
                    name("bpy").attr("context").attr("window").attr("scene"),
                    name("src"),
                );
            });
            d.ret(name("paths"));
        },
    );

    b.def("card_material", &["name", "bc_path"], |d| {
        d.set(
            "mat",
            bpy_data("materials")
                .method("get", vec![pos(s("M_").add(name("name")))])
                .or(bpy_data("materials").method("new", vec![pos(s("M_").add(name("name")))])),
        );
        d.set("nt", name("mat").attr("node_tree"));
        d.set(
            "bsdf",
            call("_node", vec![pos(name("nt")), pos(s("BSDF_PRINCIPLED"))]),
        );
        d.set(
            "tex",
            call("_node", vec![pos(name("nt")), pos(s("TEX_IMAGE"))]).or(name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeTexImage"))])),
        );
        d.assign(
            name("tex").attr("image"),
            bpy_data("images").method(
                "load",
                vec![pos(name("bc_path")), kw("check_existing", boolean(true))],
            ),
        );
        d.assign(
            name("tex").attr("location"),
            tuple(vec![
                name("bsdf").attr("location").attr("x").sub(int(320)),
                name("bsdf").attr("location").attr("y"),
            ]),
        );
        d.expr(name("nt").attr("links").method(
            "new",
            vec![
                pos(name("tex").attr("outputs").at(s("Color"))),
                pos(name("bsdf").attr("inputs").at(s("Base Color"))),
            ],
        ));
        d.expr(name("nt").attr("links").method(
            "new",
            vec![
                pos(name("tex").attr("outputs").at(s("Alpha"))),
                pos(name("bsdf").attr("inputs").at(s("Alpha"))),
            ],
        ));
        d.assign(
            name("bsdf")
                .attr("inputs")
                .at(s("Roughness"))
                .attr("default_value"),
            float(0.45),
        );
        d.assign(name("mat").attr("surface_render_method"), s("DITHERED"));
        d.assign(name("mat").attr("use_backface_culling"), boolean(false));
        d.ret(name("mat"));
    });
}

fn groom_program(o: &Options, surface: &str) -> Block {
    let mut b = Block::new();
    def_common(&mut b);
    helpers::object_mode(&mut b);
    b.set("_surf", bpy_data("objects").at(s(surface)));
    b.if_(name("_surf").attr("data").attr("uv_layers").not(), |t| {
        t.raise(call(
            "ValueError",
            vec![pos(s(&format!(
                "{surface} needs a UV map (hair attaches by UV)"
            )))],
        ));
    });
    if let Some(mask) = &o.mask {
        b.if_(
            s(mask).in_(name("_surf").attr("vertex_groups")).not(),
            |t| {
                t.raise(call(
                    "KeyError",
                    vec![pos(s(&format!("vertex group '{mask}' not on {surface}")))],
                ));
            },
        );
    }
    b.set("_before", call("set", vec![pos(bpy_data("objects"))]));
    b.expr(
        name("bpy")
            .attr("ops")
            .attr("object")
            .method("select_all", vec![kw("action", s("DESELECT"))]),
    );
    b.expr(name("_surf").method("select_set", vec![pos(boolean(true))]));
    b.assign(
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .attr("objects")
            .attr("active"),
        name("_surf"),
    );
    b.with_(
        name("bpy").attr("context").method(
            "temp_override",
            vec![
                kw("object", name("_surf")),
                kw("active_object", name("_surf")),
                kw("selected_objects", list(vec![name("_surf")])),
            ],
        ),
        None,
        |w| {
            w.expr(
                name("bpy")
                    .attr("ops")
                    .attr("object")
                    .method("curves_empty_hair_add", vec![]),
            );
        },
    );
    b.set(
        "_hair",
        call(
            "next",
            vec![pos(call(
                "iter",
                vec![pos(comp(
                    name("o"),
                    name("o"),
                    bpy_data("objects"),
                    Some(
                        name("o")
                            .in_(name("_before"))
                            .not()
                            .and(name("o").attr("type").eq(s("CURVES"))),
                    ),
                ))],
            ))],
        ),
    );
    b.assign(name("_hair").attr("name"), s(&o.name));
    b.assign(name("_hair").attr("data").attr("name"), s(&o.name));
    b.set("_asset", call("_assets", vec![]));

    let mut gen_inputs = vec![
        ("Hair Length", float(o.length)),
        ("Density", float(o.density)),
        ("Control Points", int(o.points)),
        ("Seed", int(o.seed)),
    ];
    if let Some(mask) = &o.mask {
        gen_inputs.push(("Density Mask", tuple(vec![s("ATTR"), s(mask)])));
    }
    b.expr(call(
        "_modifier",
        vec![
            pos(name("_hair")),
            pos(name("_asset").at(s("Generate Hair Curves"))),
            pos(kwd(gen_inputs)),
        ],
    ));

    if o.children > 0.0 {
        let mut ch = vec![
            ("Density", float(o.children)),
            ("Viewport Amount", float(o.viewport)),
            ("Interpolation Guides", int(4)),
            ("Seed", int(o.seed)),
        ];
        if let Some(mask) = &o.mask {
            ch.push(("Density Mask", tuple(vec![s("ATTR"), s(mask)])));
        }
        b.expr(call(
            "_modifier",
            vec![
                pos(name("_hair")),
                pos(name("_asset").at(s("Interpolate Hair Curves"))),
                pos(kwd(ch)),
            ],
        ));
    }
    b.set(
        "_guide",
        call("max", vec![pos(float(0.004)), pos(float(o.length * 0.1))]),
    );
    if o.clump > 0.0 {
        b.expr(call(
            "_modifier",
            vec![
                pos(name("_hair")),
                pos(name("_asset").at(s("Clump Hair Curves"))),
                pos(kwd(vec![
                    ("Factor", float(o.clump)),
                    ("Shape", float(0.5)),
                    ("Guide Distance", name("_guide")),
                    ("Seed", int(o.seed)),
                ])),
            ],
        ));
    }
    if o.curl > 0.0 {
        b.expr(call(
            "_modifier",
            vec![
                pos(name("_hair")),
                pos(name("_asset").at(s("Curl Hair Curves"))),
                pos(kwd(vec![
                    ("Factor", float(1.0)),
                    ("Radius", float(o.curl)),
                    ("Frequency", float(3.0)),
                    ("Guide Distance", name("_guide")),
                    ("Seed", int(o.seed)),
                ])),
            ],
        ));
    }
    if o.droop > 0.0 {
        b.expr(call(
            "_modifier",
            vec![
                pos(name("_hair")),
                pos(name("_asset").at(s("Displace Hair Curves"))),
                pos(kwd(vec![
                    (
                        "Displace Vector",
                        vec3(float(0.0), float(0.0), float(-o.droop * o.length)),
                    ),
                    ("Shape", float(0.35)),
                ])),
            ],
        ));
        b.expr(call(
            "_modifier",
            vec![
                pos(name("_hair")),
                pos(name("_asset").at(s("Shrinkwrap Hair Curves"))),
                pos(kwd(vec![
                    ("Surface Input Type", s("Object")),
                    ("Surface:Object", name("_surf")),
                    ("Offset Distance", float(0.002)),
                    ("Lock Roots", boolean(true)),
                ])),
            ],
        ));
    }
    if o.noise > 0.0 {
        b.expr(call(
            "_modifier",
            vec![
                pos(name("_hair")),
                pos(name("_asset").at(s("Hair Curves Noise"))),
                pos(kwd(vec![
                    ("Distance", float(o.noise)),
                    ("Seed", int(o.seed)),
                ])),
            ],
        ));
    }
    b.expr(call(
        "_modifier",
        vec![
            pos(name("_hair")),
            pos(name("_asset").at(s("Set Hair Curve Profile"))),
            pos(kwd(vec![
                ("Radius", float(o.radius)),
                ("Shape", float(0.5)),
            ])),
        ],
    ));

    b.set(
        "_mat",
        call(
            "_hair_material",
            vec![
                pos(s(&format!("M_{}", o.name))),
                pos(float(o.melanin)),
                pos(float(o.redness)),
                pos(float(o.roughness)),
            ],
        ),
    );
    b.expr(
        name("_hair")
            .attr("data")
            .attr("materials")
            .method("clear", vec![]),
    );
    b.expr(
        name("_hair")
            .attr("data")
            .attr("materials")
            .method("append", vec![pos(name("_mat"))]),
    );
    b.for_(name("_md"), name("_hair").attr("modifiers"), |t| {
        t.if_(
            name("_md").attr("node_group").and(
                name("_md")
                    .attr("node_group")
                    .attr("name")
                    .eq(s("Generate Hair Curves")),
            ),
            |u| {
                interface_ids(u, "_ids", name("_md").attr("node_group"));
                u.assign(
                    call(
                        "getattr",
                        vec![
                            pos(name("_md").attr("properties").attr("inputs")),
                            pos(name("_ids").at(s("Hair Material"))),
                        ],
                    )
                    .attr("value"),
                    name("_mat"),
                );
            },
        );
    });
    b.set(
        "_stats",
        call("curve_stats", vec![pos(name("_hair")), pos(name("_surf"))]),
    );
    b.set(
        "_res",
        kwd(vec![
            ("ok", boolean(true)),
            ("hair", name("_hair").attr("name")),
            ("surface", s(surface)),
            (
                "modifiers",
                comp(
                    name("m").attr("name"),
                    name("m"),
                    name("_hair").attr("modifiers"),
                    None,
                ),
            ),
            (
                "surface_modifiers",
                comp(
                    name("m").attr("name"),
                    name("m"),
                    name("_surf").attr("modifiers"),
                    None,
                ),
            ),
            ("material", name("_mat").attr("name")),
        ]),
    );
    b.expr(name("_res").method("update", vec![pos(name("_stats"))]));
    save_and_emit(&mut b, o);
    b
}

fn cards_program(o: &Options, cards: &str) -> Block {
    let mut b = Block::new();
    def_common(&mut b);
    helpers::object_mode(&mut b);
    b.set("_hair", bpy_data("objects").at(s(cards)));
    b.set("_card_name", s(&format!("{cards}Card")));
    b.set(
        "_built",
        call(
            "build_cards",
            vec![
                pos(name("_hair")),
                pos(int(o.card_count)),
                pos(float(o.card_width)),
                pos(int(o.atlas_columns)),
                pos(int(o.seed)),
            ],
        ),
    );
    b.set(
        "_paths",
        call(
            "render_atlas",
            vec![
                pos(name("_card_name")),
                pos(int(o.atlas_columns)),
                pos(int(o.atlas_res)),
                pos(s(&o.out)),
                pos(int(o.seed)),
            ],
        ),
    );
    b.set(
        "_mat",
        call(
            "card_material",
            vec![pos(name("_card_name")), pos(name("_paths").at(s("BC")))],
        ),
    );
    b.expr(
        name("_built")
            .at(int(0))
            .attr("data")
            .attr("materials")
            .method("clear", vec![]),
    );
    b.expr(
        name("_built")
            .at(int(0))
            .attr("data")
            .attr("materials")
            .method("append", vec![pos(name("_mat"))]),
    );
    b.if_(name("_hair").attr("parent"), |t| {
        t.assign(
            name("_built").at(int(0)).attr("parent"),
            name("_hair").attr("parent"),
        );
        t.assign(
            name("_built").at(int(0)).attr("matrix_parent_inverse"),
            name("_hair")
                .attr("parent")
                .attr("matrix_world")
                .method("inverted", vec![]),
        );
    });
    b.set(
        "_res",
        kwd(vec![
            ("ok", boolean(true)),
            ("cards", name("_built").at(int(0)).attr("name")),
            ("card_count", name("_built").at(int(1))),
            ("tris", name("_built").at(int(2)).mul(int(2))),
            ("atlas", name("_paths")),
            ("material", name("_mat").attr("name")),
        ]),
    );
    save_and_emit(&mut b, o);
    b
}

fn save_and_emit(b: &mut Block, o: &Options) {
    if let Some(path) = &o.save {
        b.assign(name("_res").at(s("saved")), s(path));
        helpers::save_blend(b, path);
    }
    b.expr(call("_emit", vec![pos(name("_res"))]));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Options {
        Options {
            surface: None,
            cards: None,
            mask: None,
            density: 2000.0,
            children: 100000.0,
            viewport: 0.2,
            length: 0.12,
            points: 12,
            clump: 0.5,
            curl: 0.0,
            droop: 0.8,
            noise: 0.003,
            radius: 0.00005,
            melanin: 0.65,
            redness: 0.1,
            roughness: 0.3,
            seed: 0,
            name: "Hair".into(),
            card_count: 120,
            card_width: 0.012,
            atlas_columns: 8,
            atlas_res: 1024,
            out: "//textures".into(),
            save: None,
        }
    }

    #[test]
    fn requires_surface_or_cards() {
        assert!(run(&base(), None).is_err());
    }
}
