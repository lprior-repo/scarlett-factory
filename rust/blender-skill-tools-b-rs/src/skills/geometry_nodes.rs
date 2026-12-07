//! Node-tree builder: a JSON spec becomes a Geometry, Shader or Compositor node tree; the tree can
//! be applied as a modifier with input values (`@attr` feeds an attribute), and node types' sockets
//! can be described. Argument parsing (`--set` values) and the spec literal are native Rust; the
//! tree construction runs inside Blender and is emitted at runtime as `bpy` calls.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    self, Block, Expr, boolean, call, comp, dict, float, int, kw, lambda, list, name, none, pos, s,
    star, ternary, tuple,
};

/// Interface socket type keyword (as in the spec) to `NodeSocket*` class suffix.
const SOCKETS: &[(&str, &str)] = &[
    ("GEOMETRY", "Geometry"),
    ("FLOAT", "Float"),
    ("INT", "Int"),
    ("BOOLEAN", "Bool"),
    ("BOOL", "Bool"),
    ("VECTOR", "Vector"),
    ("COLOR", "Color"),
    ("RGBA", "Color"),
    ("STRING", "String"),
    ("OBJECT", "Object"),
    ("COLLECTION", "Collection"),
    ("MATERIAL", "Material"),
    ("IMAGE", "Image"),
    ("ROTATION", "Rotation"),
    ("MATRIX", "Matrix"),
    ("MENU", "Menu"),
    ("SHADER", "Shader"),
    ("BUNDLE", "Bundle"),
    ("CLOSURE", "Closure"),
];
/// Spec `tree` kind to Blender node tree class.
const TREES: &[(&str, &str)] = &[
    ("geometry", "GeometryNodeTree"),
    ("shader", "ShaderNodeTree"),
    ("compositor", "CompositorNodeTree"),
];
/// Modifier inputs reported as warnings are capped at this many.
const MAX_WARNINGS: i64 = 10;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// JSON tree spec (see `blender-geometry-nodes/SKILL.md`).
    pub spec: Option<PathBuf>,
    /// Object to receive a Geometry Nodes modifier running the built tree.
    pub apply: Option<String>,
    /// `Name=value` modifier inputs for `apply`. `@attr` reads a named attribute.
    pub set: Vec<String>,
    /// Node type names to describe (sockets and properties); skips building.
    pub describe: Vec<String>,
    pub save: Option<String>,
}

/// Parses a `--set` value the way the original `_parse_val` did: int, float, comma tuple of
/// floats, boolean, else the string unchanged.
pub fn parse_val(v: &str) -> Result<Expr> {
    if let Ok(i) = v.parse::<i64>() {
        return Ok(int(i));
    }
    if let Ok(f) = v.parse::<f64>() {
        return Ok(float(f));
    }
    if v.contains(',') {
        let parts = v
            .split(',')
            .map(|p| {
                p.trim()
                    .parse::<f64>()
                    .map(float)
                    .with_context(|| format!("not a number in tuple value {v:?}"))
            })
            .collect::<Result<Vec<_>>>()?;
        return Ok(tuple(parts));
    }
    Ok(match v.to_ascii_lowercase().as_str() {
        "true" => boolean(true),
        "false" => boolean(false),
        _ => s(v),
    })
}

/// Splits `Name=value` at the first `=`.
fn split_set(kv: &str) -> Result<(&str, &str)> {
    kv.split_once('=')
        .ok_or_else(|| anyhow!("--set expects Name=value, got {kv:?}"))
}

/// JSON to a Python literal (`None`, bool, int, float, str, list, dict).
pub fn json_expr(v: &Value) -> Expr {
    match v {
        Value::Null => none(),
        Value::Bool(b) => boolean(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => int(i),
            None => float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(t) => s(t),
        Value::Array(items) => list(items.iter().map(json_expr).collect()),
        Value::Object(map) => dict(map.iter().map(|(k, v)| (s(k), json_expr(v))).collect()),
    }
}

/// Node-tree construction and socket lookup, `_build` / `_sock` / `_layout` in the Blender program.
fn def_helpers(b: &mut Block) {
    b.set(
        "_SOCK",
        dict(
            SOCKETS
                .iter()
                .map(|(k, v)| (s(k), s(&format!("NodeSocket{v}"))))
                .collect(),
        ),
    );
    b.set(
        "_TREE",
        dict(TREES.iter().map(|(k, v)| (s(k), s(v))).collect()),
    );
    def_sock(b);
    def_build(b);
    def_layout(b);
    def_apply(b);
}

fn def_sock(b: &mut Block) {
    b.def("_sock", &["nodes", "ref", "outputs"], |d| {
        d.assign(
            tuple(vec![name("_nm"), name("_"), name("key")]),
            name("ref").method("partition", vec![pos(s("."))]),
        );
        d.set("_n", name("nodes").at(name("_nm")));
        d.set(
            "_coll",
            ternary(
                name("outputs"),
                name("_n").attr("outputs"),
                name("_n").attr("inputs"),
            ),
        );
        d.if_(name("key").method("isdigit", vec![]), |t| {
            t.ret(name("_coll").at(call("int", vec![pos(name("key"))])));
        });
        let enabled_named = comp(
            name("s"),
            name("s"),
            name("_coll"),
            Some(
                name("s")
                    .attr("name")
                    .eq(name("key"))
                    .and(name("s").attr("enabled")),
            ),
        );
        d.set(
            "_s",
            call(
                "next",
                vec![pos(call("iter", vec![pos(enabled_named)])), pos(none())],
            )
            .or(name("_coll").method("get", vec![pos(name("key"))])),
        );
        d.if_(name("_s").identical_none(), |t| {
            let have = comp(
                name("s").attr("name"),
                name("s"),
                name("_coll"),
                Some(name("s").attr("enabled")),
            );
            let msg = name("ref")
                .add(s(": no "))
                .add(ternary(name("outputs"), s("output"), s("input")))
                .add(s(" '"))
                .add(name("key"))
                .add(s("' on "))
                .add(name("_n").attr("bl_idname"))
                .add(s("; have "))
                .add(call("str", vec![pos(have)]));
            t.raise(call("KeyError", vec![pos(msg)]));
        });
        d.ret(name("_s"));
    });
}

/// The `spec.get(key, default)` read used throughout `_build`.
fn spec_get(key: &str, default: Expr) -> Expr {
    name("spec").method("get", vec![pos(s(key)), pos(default)])
}

/// `[val] if isinstance(val, str) else val`, the one-node shorthand of the spec.
fn normalize_node(b: &mut Block) {
    b.assign(
        name("val"),
        ternary(
            call("isinstance", vec![pos(name("val")), pos(name("str"))]),
            list(vec![name("val")]),
            name("val"),
        ),
    );
}

fn def_build(b: &mut Block) {
    b.def("_build", &["spec"], |d| {
        d.set("_kind", spec_get("tree", s("geometry")));
        d.if_else(
            name("_kind")
                .eq(s("shader"))
                .and(spec_get("material", none())),
            |t| {
                t.set(
                    "_mat",
                    name("bpy")
                        .attr("data")
                        .attr("materials")
                        .method("get", vec![pos(name("spec").at(s("material")))])
                        .or(name("bpy")
                            .attr("data")
                            .attr("materials")
                            .method("new", vec![pos(name("spec").at(s("material")))])),
                );
                t.set("_nt", name("_mat").attr("node_tree"));
                t.if_(spec_get("clear", boolean(true)), |c| {
                    c.expr(name("_nt").attr("nodes").method("clear", vec![]));
                });
            },
            |e| {
                e.set(
                    "_nt",
                    name("bpy")
                        .attr("data")
                        .attr("node_groups")
                        .method("get", vec![pos(name("spec").at(s("name")))]),
                );
                e.if_(name("_nt").identical_none(), |n| {
                    n.assign(
                        name("_nt"),
                        name("bpy").attr("data").attr("node_groups").method(
                            "new",
                            vec![
                                pos(name("spec").at(s("name"))),
                                pos(name("_TREE").at(name("_kind"))),
                            ],
                        ),
                    );
                });
                e.expr(name("_nt").attr("nodes").method("clear", vec![]));
                e.expr(name("_nt").attr("interface").method("clear", vec![]));
                e.for_(
                    tuple(vec![name("io"), name("key")]),
                    tuple(vec![
                        tuple(vec![s("INPUT"), s("inputs")]),
                        tuple(vec![s("OUTPUT"), s("outputs")]),
                    ]),
                    |f| {
                        f.for_(name("item"), spec_get_at(name("key")), |g| {
                            g.set(
                                "_sk",
                                name("_nt").attr("interface").method(
                                    "new_socket",
                                    vec![
                                        pos(name("item").at(int(0))),
                                        kw("in_out", name("io")),
                                        kw(
                                            "socket_type",
                                            name("_SOCK").at(name("item")
                                                .at(int(1))
                                                .method("upper", vec![])),
                                        ),
                                    ],
                                ),
                            );
                            g.if_(
                                call("len", vec![pos(name("item"))])
                                    .gt(int(2))
                                    .and(name("item").at(int(2)).not_identical_none())
                                    .and(call(
                                        "hasattr",
                                        vec![pos(name("_sk")), pos(s("default_value"))],
                                    )),
                                |h| {
                                    h.assign(
                                        name("_sk").attr("default_value"),
                                        name("item").at(int(2)),
                                    );
                                },
                            );
                            g.for_(
                                tuple(vec![name("k"), name("v")]),
                                ternary(
                                    call("len", vec![pos(name("item"))]).gt(int(3)),
                                    name("item").at(int(3)),
                                    dict(vec![]),
                                )
                                .method("items", vec![]),
                                |h| {
                                    h.expr(call(
                                        "setattr",
                                        vec![
                                            pos(name("_sk")),
                                            pos(dict(vec![
                                                (s("min"), s("min_value")),
                                                (s("max"), s("max_value")),
                                            ])
                                            .method("get", vec![pos(name("k")), pos(name("k"))])),
                                            pos(name("v")),
                                        ],
                                    ));
                                },
                            );
                        });
                    },
                );
                e.if_(name("_kind").eq(s("geometry")), |g| {
                    g.assign(name("_nt").attr("is_modifier"), boolean(true));
                });
            },
        );
        d.set("_nodes", dict(vec![]));
        d.if_(
            name("_kind")
                .ne(s("shader"))
                .or(spec_get("material", none()).not()),
            |t| {
                t.assign(
                    name("_nodes").at(s("in")),
                    name("_nt")
                        .attr("nodes")
                        .method("new", vec![pos(s("NodeGroupInput"))]),
                );
                t.assign(
                    name("_nodes").at(s("out")),
                    name("_nt")
                        .attr("nodes")
                        .method("new", vec![pos(s("NodeGroupOutput"))]),
                );
            },
        );
        d.for_(
            tuple(vec![name("key"), name("val")]),
            spec_get("nodes", dict(vec![])).method("items", vec![]),
            |f| {
                normalize_node(f);
                f.set(
                    "_n",
                    name("_nt")
                        .attr("nodes")
                        .method("new", vec![pos(name("val").at(int(0)))]),
                );
                f.assign(name("_n").attr("name"), name("key"));
                f.assign(name("_n").attr("label"), name("key"));
                f.for_(
                    tuple(vec![name("k"), name("v")]),
                    ternary(
                        call("len", vec![pos(name("val"))]).gt(int(1)),
                        name("val").at(int(1)),
                        dict(vec![]),
                    )
                    .method("items", vec![]),
                    |g| {
                        g.if_else(
                            name("k")
                                .eq(s("data_type"))
                                .and(call("hasattr", vec![pos(name("_n")), pos(s("data_type"))])),
                            |h| {
                                h.assign(name("_n").attr("data_type"), name("v"));
                            },
                            |h| {
                                h.expr(call(
                                    "setattr",
                                    vec![
                                        pos(name("_n")),
                                        pos(name("k")),
                                        pos(ternary(
                                            name("k").eq(s("object")),
                                            name("bpy")
                                                .attr("data")
                                                .attr("objects")
                                                .method("get", vec![pos(name("v"))]),
                                            name("v"),
                                        )),
                                    ],
                                ));
                            },
                        );
                    },
                );
                f.for_(
                    tuple(vec![name("coll_name"), name("items")]),
                    ternary(
                        call("len", vec![pos(name("val"))]).gt(int(3)),
                        name("val").at(int(3)),
                        dict(vec![]),
                    )
                    .method("items", vec![]),
                    |g| {
                        g.set(
                            "_coll",
                            call("getattr", vec![pos(name("_n")), pos(name("coll_name"))]),
                        );
                        g.expr(name("_coll").method("clear", vec![]));
                        g.for_(name("it"), name("items"), |h| {
                            h.expr(name("_coll").method("new", vec![star(name("it"))]));
                        });
                    },
                );
                f.assign(name("_nodes").at(name("key")), name("_n"));
            },
        );
        d.for_(name("pr"), spec_get("pairs", list(vec![])), |f| {
            f.expr(name("_nodes").at(name("pr").at(int(0))).method(
                "pair_with_output",
                vec![pos(name("_nodes").at(name("pr").at(int(1))))],
            ));
        });
        // Defaults after pairing: zone sockets exist only once paired.
        d.for_(
            tuple(vec![name("key"), name("val")]),
            spec_get("nodes", dict(vec![])).method("items", vec![]),
            |f| {
                normalize_node(f);
                f.for_(
                    tuple(vec![name("k"), name("v")]),
                    ternary(
                        call("len", vec![pos(name("val"))]).gt(int(2)),
                        name("val").at(int(2)),
                        dict(vec![]),
                    )
                    .method("items", vec![]),
                    |g| {
                        g.set(
                            "_s",
                            call(
                                "_sock",
                                vec![
                                    pos(name("_nodes")),
                                    pos(name("key").add(s(".")).add(name("k"))),
                                    pos(boolean(false)),
                                ],
                            ),
                        );
                        g.assign(
                            name("_s").attr("default_value"),
                            ternary(
                                call("isinstance", vec![pos(name("v")), pos(name("str"))])
                                    .and(name("_s").attr("type").eq(s("OBJECT"))),
                                name("bpy")
                                    .attr("data")
                                    .attr("objects")
                                    .method("get", vec![pos(name("v")), pos(name("v"))]),
                                name("v"),
                            ),
                        );
                    },
                );
            },
        );
        d.for_(name("pr"), spec_get("links", list(vec![])), |f| {
            f.expr(name("_nt").attr("links").method(
                "new",
                vec![
                    pos(call(
                        "_sock",
                        vec![
                            pos(name("_nodes")),
                            pos(name("pr").at(int(0))),
                            pos(boolean(true)),
                        ],
                    )),
                    pos(call(
                        "_sock",
                        vec![
                            pos(name("_nodes")),
                            pos(name("pr").at(int(1))),
                            pos(boolean(false)),
                        ],
                    )),
                ],
            ));
        });
        d.expr(call("_layout", vec![pos(name("_nt"))]));
        d.ret(name("_nt"));
    });
}

/// `spec.get(key, [])` as the iterable for a section (`inputs` / `outputs`).
fn spec_get_at(key: Expr) -> Expr {
    name("spec").method("get", vec![pos(key), pos(list(vec![]))])
}

fn def_layout(b: &mut Block) {
    b.def("_layout", &["nt"], |d| {
        d.set("_depth", dict(vec![]));
        d.for_(name("n"), name("nt").attr("nodes"), |f| {
            f.assign(name("_depth").at(name("n")), int(0));
        });
        d.for_(
            name("_i"),
            call(
                "range",
                vec![pos(call("len", vec![pos(name("nt").attr("nodes"))]))],
            ),
            |f| {
                f.set("_changed", boolean(false));
                f.for_(name("l"), name("nt").attr("links"), |g| {
                    g.set(
                        "_d",
                        name("_depth").at(name("l").attr("from_node")).add(int(1)),
                    );
                    g.if_(
                        name("_d").gt(name("_depth").at(name("l").attr("to_node"))),
                        |h| {
                            h.assign(
                                tuple(vec![
                                    name("_depth").at(name("l").attr("to_node")),
                                    name("_changed"),
                                ]),
                                tuple(vec![name("_d"), boolean(true)]),
                            );
                        },
                    );
                });
                f.if_(name("_changed").not(), |g| {
                    g.brk();
                });
            },
        );
        d.set("_rows", dict(vec![]));
        d.for_(
            tuple(vec![name("n"), name("d")]),
            call(
                "sorted",
                vec![
                    pos(name("_depth").method("items", vec![])),
                    kw("key", lambda(&["kv"], name("kv").at(int(1)))),
                ],
            ),
            |f| {
                f.set(
                    "_r",
                    name("_rows").method("get", vec![pos(name("d")), pos(int(0))]),
                );
                f.assign(
                    name("n").attr("location"),
                    tuple(vec![
                        name("d").mul(int(260)),
                        name("_r").neg().mul(int(220)),
                    ]),
                );
                f.assign(name("_rows").at(name("d")), name("_r").add(int(1)));
            },
        );
    });
}

fn def_apply(b: &mut Block) {
    b.def("_apply", &["nt", "ob_name", "values"], |d| {
        d.set(
            "_ob",
            name("bpy").attr("data").attr("objects").at(name("ob_name")),
        );
        d.set(
            "_mod",
            call(
                "next",
                vec![
                    pos(call(
                        "iter",
                        vec![pos(comp(
                            name("m"),
                            name("m"),
                            name("_ob").attr("modifiers"),
                            Some(
                                name("m")
                                    .attr("type")
                                    .eq(s("NODES"))
                                    .and(name("m").attr("node_group").eq(name("nt"))),
                            ),
                        ))],
                    )),
                    pos(none()),
                ],
            )
            .or(name("_ob")
                .attr("modifiers")
                .method("new", vec![pos(name("nt").attr("name")), pos(s("NODES"))])),
        );
        d.assign(name("_mod").attr("node_group"), name("nt"));
        d.set("_ids", dict(vec![]));
        d.for_(
            name("i"),
            name("nt").attr("interface").attr("items_tree"),
            |f| {
                f.if_(
                    call(
                        "getattr",
                        vec![pos(name("i")), pos(s("in_out")), pos(s(""))],
                    )
                    .eq(s("INPUT")),
                    |g| {
                        g.assign(
                            name("_ids").at(name("i").attr("name")),
                            name("i").attr("identifier"),
                        );
                    },
                );
            },
        );
        d.for_(
            tuple(vec![name("k"), name("v")]),
            name("values").method("items", vec![]),
            |f| {
                f.set(
                    "_item",
                    call(
                        "getattr",
                        vec![
                            pos(name("_mod").attr("properties").attr("inputs")),
                            pos(name("_ids").at(name("k"))),
                        ],
                    ),
                );
                f.if_else(
                    call("isinstance", vec![pos(name("v")), pos(name("str"))])
                        .and(name("v").method("startswith", vec![pos(s("@"))])),
                    |g| {
                        g.assign(name("_item").attr("type"), s("ATTRIBUTE"));
                        g.assign(
                            name("_item").attr("attribute_name"),
                            name("v").slice(Some(int(1)), None),
                        );
                    },
                    |g| {
                        g.assign(
                            name("_item").attr("value"),
                            ternary(
                                call("isinstance", vec![pos(name("v")), pos(name("str"))]),
                                name("bpy")
                                    .attr("data")
                                    .attr("objects")
                                    .method("get", vec![pos(name("v")), pos(name("v"))]),
                                name("v"),
                            ),
                        );
                    },
                );
            },
        );
        d.ret(name("_mod"));
    });
}

/// `_describe(types)`: inputs, outputs and settable properties of each node type, from a
/// throwaway node group that is removed again.
fn def_describe(b: &mut Block) {
    b.def("_describe", &["types"], |d| {
        d.set("_out", dict(vec![]));
        d.for_(name("t"), name("types"), |f| {
            f.set(
                "_kind",
                ternary(
                    name("t")
                        .method("startswith", vec![pos(s("GeometryNode"))])
                        .or(name("t").method(
                            "startswith",
                            vec![pos(tuple(vec![s("FunctionNode"), s("Node")]))],
                        )),
                    s("GeometryNodeTree"),
                    ternary(
                        name("t").method("startswith", vec![pos(s("CompositorNode"))]),
                        s("CompositorNodeTree"),
                        s("ShaderNodeTree"),
                    ),
                ),
            );
            f.set(
                "_ng",
                name("bpy")
                    .attr("data")
                    .attr("node_groups")
                    .method("new", vec![pos(s("__describe__")), pos(name("_kind"))]),
            );
            f.try_finally(
                |t| {
                    t.try_exc(
                        "RuntimeError",
                        "e",
                        |t| {
                            t.set(
                                "_n",
                                name("_ng")
                                    .attr("nodes")
                                    .method("new", vec![pos(name("t"))]),
                            );
                            t.def("_sock_info", &["sk"], |g| {
                                g.set(
                                    "_dv",
                                    call(
                                        "getattr",
                                        vec![pos(name("sk")), pos(s("default_value")), pos(none())],
                                    ),
                                );
                                g.if_else(
                                    name("_dv")
                                        .not_identical_none()
                                        .and(call(
                                            "hasattr",
                                            vec![pos(name("_dv")), pos(s("__len__"))],
                                        ))
                                        .and(
                                            call(
                                                "isinstance",
                                                vec![pos(name("_dv")), pos(name("str"))],
                                            )
                                            .not(),
                                        ),
                                    |h| {
                                        h.assign(
                                            name("_dv"),
                                            comp(
                                                call("round", vec![pos(name("x")), pos(int(4))]),
                                                name("x"),
                                                name("_dv"),
                                                None,
                                            ),
                                        );
                                    },
                                    |h| {
                                        h.if_(
                                            call(
                                                "isinstance",
                                                vec![pos(name("_dv")), pos(name("float"))],
                                            ),
                                            |k| {
                                                k.assign(
                                                    name("_dv"),
                                                    call(
                                                        "round",
                                                        vec![pos(name("_dv")), pos(int(4))],
                                                    ),
                                                );
                                            },
                                        );
                                    },
                                );
                                g.ret(ternary(
                                    name("_dv").not_identical_none().and(
                                        call(
                                            "isinstance",
                                            vec![
                                                pos(name("_dv")),
                                                pos(name("bpy").attr("types").attr("ID")),
                                            ],
                                        )
                                        .not(),
                                    ),
                                    list(vec![
                                        name("sk").attr("name"),
                                        name("sk").attr("type"),
                                        name("_dv"),
                                    ]),
                                    list(vec![name("sk").attr("name"), name("sk").attr("type")]),
                                ));
                            });
                            t.set("_props", dict(vec![]));
                            t.for_(
                                name("p"),
                                name("_n").attr("bl_rna").attr("properties"),
                                |g| {
                                    g.if_(
                                        name("p").attr("is_readonly").not().and(
                                            name("p")
                                                .attr("identifier")
                                                .in_(
                                                    name("bpy")
                                                        .attr("types")
                                                        .attr("Node")
                                                        .attr("bl_rna")
                                                        .attr("properties"),
                                                )
                                                .not(),
                                        ),
                                        |h| {
                                            h.assign(
                                                name("_props").at(name("p").attr("identifier")),
                                                ternary(
                                                    name("p").attr("type").eq(s("ENUM")),
                                                    comp(
                                                        name("i").attr("identifier"),
                                                        name("i"),
                                                        name("p").attr("enum_items"),
                                                        None,
                                                    ),
                                                    name("p").attr("type"),
                                                ),
                                            );
                                        },
                                    );
                                },
                            );
                            t.assign(
                                name("_out").at(name("t")),
                                dict(vec![
                                    (
                                        s("inputs"),
                                        comp(
                                            call("_sock_info", vec![pos(name("s"))]),
                                            name("s"),
                                            name("_n").attr("inputs"),
                                            Some(name("s").attr("enabled")),
                                        ),
                                    ),
                                    (
                                        s("outputs"),
                                        comp(
                                            call("_sock_info", vec![pos(name("s"))]),
                                            name("s"),
                                            name("_n").attr("outputs"),
                                            Some(name("s").attr("enabled")),
                                        ),
                                    ),
                                    (s("props"), name("_props")),
                                ]),
                            );
                        },
                        |h| {
                            h.assign(
                                name("_out").at(name("t")),
                                dict(vec![(s("error"), call("str", vec![pos(name("e"))]))]),
                            );
                        },
                    );
                },
                |g| {
                    g.expr(
                        name("bpy")
                            .attr("data")
                            .attr("node_groups")
                            .method("remove", vec![pos(name("_ng"))]),
                    );
                },
            );
        });
        d.ret(name("_out"));
    });
}

/// Program for `--describe`.
fn describe_program(types: &[String]) -> Block {
    let mut b = Block::new();
    def_describe(&mut b);
    b.expr(py::call(
        "_emit",
        vec![pos(dict(vec![
            (s("ok"), boolean(true)),
            (
                s("nodes"),
                call(
                    "_describe",
                    vec![pos(list(types.iter().map(|t| s(t)).collect()))],
                ),
            ),
        ]))],
    ));
    b
}

/// Program that builds the spec's tree, optionally applies it as a modifier, and saves.
fn build_program(
    spec: &Value,
    apply: Option<(&str, Vec<(Expr, Expr)>)>,
    save: Option<&str>,
) -> Block {
    let mut b = Block::new();
    b.import("bpy");
    def_helpers(&mut b);
    b.set("_spec", json_expr(spec));
    b.set("_nt", call("_build", vec![pos(name("_spec"))]));
    b.set(
        "_res",
        dict(vec![
            (s("ok"), boolean(true)),
            (s("tree"), name("_nt").attr("name")),
            (
                s("nodes"),
                call("len", vec![pos(name("_nt").attr("nodes"))]),
            ),
            (
                s("links"),
                call("len", vec![pos(name("_nt").attr("links"))]),
            ),
        ]),
    );
    if let Some((object, values)) = apply {
        b.set(
            "_mod",
            call(
                "_apply",
                vec![pos(name("_nt")), pos(s(object)), pos(dict(values))],
            ),
        );
        b.set(
            "_ob",
            name("bpy").attr("data").attr("objects").at(s(object)),
        );
        b.set(
            "_eo",
            name("_ob").method(
                "evaluated_get",
                vec![pos(name("bpy")
                    .attr("context")
                    .attr("evaluated_depsgraph_get")
                    .call0())],
            ),
        );
        b.set("_me", name("_eo").method("to_mesh", vec![]));
        b.assign(
            name("_res").at(s("evaluated")),
            ternary(
                name("_me"),
                dict(vec![
                    (
                        s("verts"),
                        call("len", vec![pos(name("_me").attr("vertices"))]),
                    ),
                    (
                        s("faces"),
                        call("len", vec![pos(name("_me").attr("polygons"))]),
                    ),
                ]),
                none(),
            ),
        );
        b.expr(name("_eo").method("to_mesh_clear", vec![]));
        b.assign(name("_res").at(s("modifier")), name("_mod").attr("name"));
        b.set(
            "_warn",
            comp(
                name("w").attr("message"),
                name("w"),
                call(
                    "getattr",
                    vec![
                        pos(name("_mod")),
                        pos(s("node_warnings")),
                        pos(list(vec![])),
                    ],
                ),
                None,
            ),
        );
        b.if_(name("_warn"), |t| {
            t.assign(
                name("_res").at(s("node_warnings")),
                name("_warn").slice(None, Some(int(MAX_WARNINGS))),
            );
        });
    }
    if let Some(path) = save {
        b.assign(name("_res").at(s("saved")), s(path));
        helpers::save_blend(&mut b, path);
    }
    b.expr(py::call("_emit", vec![pos(name("_res"))]));
    b
}

/// Reads a JSON tree spec from a host path; `//` is resolved against the loaded .blend first,
/// as Blender's `bpy.path.abspath` does for every user-supplied path.
fn read_spec(raw: &Path, blend: Option<&Path>) -> Result<Value> {
    let path = helpers::abspath(&raw.to_string_lossy(), blend)?;
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Resolves `--spec`/`--set` into the program and runs it.
pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    if !o.describe.is_empty() {
        return blender::execute(describe_program(&o.describe), blend);
    }
    let path = o
        .spec
        .as_ref()
        .ok_or_else(|| anyhow!("--spec or --describe is required"))?;
    let spec = read_spec(path, blend)?;
    let apply = match &o.apply {
        Some(object) => {
            let mut values = Vec::with_capacity(o.set.len());
            for kv in &o.set {
                let (k, v) = split_set(kv)?;
                values.push((s(k), parse_val(v)?));
            }
            Some((object.as_str(), values))
        }
        None => None,
    };
    blender::execute(build_program(&spec, apply, o.save.as_deref()), blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    #[test]
    fn parse_val_follows_original_order() -> anyhow::Result<()> {
        assert!(matches!(parse_val("3")?, Expr::Int(3)));
        assert!(matches!(parse_val("2.5")?, Expr::Float(f) if f == 2.5));
        assert!(matches!(parse_val("TRUE")?, Expr::Bool(true)));
        assert!(matches!(parse_val("@mask")?, Expr::Str(ref t) if t == "@mask"));
        assert_eq!(
            render(&Block(vec![py::Stmt::Expr(parse_val("1,2.5")?)])).trim(),
            "(1.0, 2.5)"
        );
        Ok(())
    }

    #[test]
    fn parse_val_rejects_bad_tuple_component() {
        assert!(parse_val("1,x").is_err());
    }

    #[test]
    fn set_requires_equals() -> anyhow::Result<()> {
        assert!(split_set("Density").is_err());
        assert_eq!(split_set("Mask=@paint")?, ("Mask", "@paint"));
        Ok(())
    }

    #[test]
    fn build_program_applies_and_saves() {
        let spec = serde_json::json!({"name": "T", "nodes": {}});
        let src = render(&build_program(
            &spec,
            Some(("Plane", vec![(s("Density"), int(20))])),
            Some("/tmp/out.blend"),
        ));
        assert!(src.contains("_apply(_nt, 'Plane', {'Density': 20})"));
        assert!(src.contains("save_as_mainfile"));
        assert!(src.contains("_res['saved'] = '/tmp/out.blend'"));
    }

    #[test]
    fn describe_program_lists_types() {
        let src = render(&describe_program(&["ShaderNodeMix".to_owned()]));
        assert!(src.contains("_describe(['ShaderNodeMix'])"));
    }

    #[test]
    fn read_spec_resolves_blender_relative_path_against_blend_directory() -> Result<()> {
        let root = std::env::temp_dir().join(format!("gn-spec-{}", std::process::id()));
        std::fs::create_dir_all(root.join("shots/nodes"))?;
        std::fs::write(root.join("shots/nodes/tree.json"), r#"{"name": "T"}"#)?;
        std::fs::write(root.join("tree.json"), r#"{"name": "parent"}"#)?;
        let blend = root.join("shots/a.blend");
        let rel = read_spec(Path::new("//nodes/tree.json"), Some(&blend));
        let nested = read_spec(Path::new("//../tree.json"), Some(&blend));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(rel?["name"], "T");
        assert_eq!(nested?["name"], "parent");
        Ok(())
    }
}
