//! Simulation setup and bake (port of `blender-simulation/scripts/sim_setup.py`): rigid bodies,
//! classic cloth with Blender's built-in presets, node-based cloth and colliders (Blender 5.2+
//! assets), then a frame-stepped bake, optionally turning rigid bodies into keyframes. Blender
//! applies the settings and bakes; Rust validates options and builds the program.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::helpers::{self, first_or_none};
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s, ternary,
    tuple,
};

const SHAPES: [&str; 8] = [
    "CONVEX_HULL",
    "MESH",
    "BOX",
    "SPHERE",
    "CAPSULE",
    "CYLINDER",
    "CONE",
    "COMPOUND",
];
const DYN_BLEND: &str = "geometry_nodes_dynamics_assets.blend";
/// Cloth settings written by a preset, in Blender's order.
const CLOTH_KEYS: [&str; 8] = [
    "quality",
    "mass",
    "tension_stiffness",
    "compression_stiffness",
    "shear_stiffness",
    "bending_stiffness",
    "tension_damping",
    "air_damping",
];

/// A preset value, typed as the Python literal it was written with.
#[derive(Debug, Clone, Copy)]
enum Num {
    I(i64),
    F(f64),
}

impl Num {
    fn expr(self) -> Expr {
        match self {
            Num::I(v) => int(v),
            Num::F(v) => float(v),
        }
    }
}

/// Blender's built-in cloth presets (`scripts/presets/cloth`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Cotton,
    Denim,
    Leather,
    Rubber,
    Silk,
}

impl Preset {
    pub fn parse(v: &str) -> Result<Self> {
        Ok(match v {
            "cotton" => Preset::Cotton,
            "denim" => Preset::Denim,
            "leather" => Preset::Leather,
            "rubber" => Preset::Rubber,
            "silk" => Preset::Silk,
            other => bail!("unknown preset {other:?} (use cotton|denim|leather|rubber|silk)"),
        })
    }

    fn name(self) -> &'static str {
        match self {
            Preset::Cotton => "cotton",
            Preset::Denim => "denim",
            Preset::Leather => "leather",
            Preset::Rubber => "rubber",
            Preset::Silk => "silk",
        }
    }

    fn values(self) -> [Num; 8] {
        use Num::{F, I};
        match self {
            Preset::Cotton => [I(5), F(0.3), I(15), I(15), I(15), F(0.5), I(5), I(1)],
            Preset::Denim => [I(12), I(1), I(40), I(40), I(40), I(10), I(25), I(1)],
            Preset::Leather => [I(15), F(0.4), I(80), I(80), I(80), I(150), I(25), I(1)],
            Preset::Rubber => [I(7), I(3), I(15), I(15), I(15), I(25), I(25), I(1)],
            Preset::Silk => [I(5), F(0.15), I(5), I(5), I(5), F(0.05), I(0), I(1)],
        }
    }
}

/// Splits one `--set Name=value` entry.
pub fn parse_set(raw: &str) -> Result<(String, String)> {
    match raw.split_once('=') {
        Some((k, v)) => Ok((k.to_owned(), v.to_owned())),
        None => bail!("--set expects Name=value, got {raw:?}"),
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub rigid: bool,
    /// Active rigid bodies; empty means selected meshes, else visible meshes.
    pub active: Vec<String>,
    /// Passive rigid bodies; same selection rule as `active`.
    pub passive: Vec<String>,
    pub shape: String,
    /// kg/m^3 for active bodies (wood 500, concrete 2400, steel 7850).
    pub density: f64,
    pub friction: f64,
    pub bounce: f64,
    pub cloth: Option<String>,
    pub preset: Preset,
    /// Vertex group whose weight-1 vertices are pinned.
    pub pin: Option<String>,
    pub colliders: Vec<String>,
    pub gn_cloth: Option<String>,
    /// Geometry-node cloth inputs as `(name, raw value)`; a leading `@` binds an attribute.
    pub set: Vec<(String, String)>,
    pub frames: Option<(i64, i64)>,
    pub bake: bool,
    /// Convert baked active rigid bodies to keyframes (for export).
    pub to_keys: bool,
    pub save: Option<String>,
}

/// A `--set` value as Python's `_num` would type it: int, then float, then bool, else string.
fn literal(raw: &str) -> Expr {
    if let Ok(v) = raw.parse::<i64>() {
        return int(v);
    }
    if let Ok(v) = raw.parse::<f64>() {
        return float(v);
    }
    match raw.to_ascii_lowercase().as_str() {
        "true" => boolean(true),
        "false" => boolean(false),
        _ => s(raw),
    }
}

fn check(o: &Options) -> Result<()> {
    if !SHAPES.contains(&o.shape.as_str()) {
        bail!("unknown shape {:?} (use {})", o.shape, SHAPES.join("|"));
    }
    Ok(())
}

/// `bpy.data.objects[<name>]`.
fn object_named(obj: &str) -> Expr {
    name("bpy").attr("data").attr("objects").at(s(obj))
}

/// `bpy.data.objects[<var>]`.
fn object_var(var: &str) -> Expr {
    name("bpy").attr("data").attr("objects").at(name(var))
}

/// `_volume(ob)`: absolute world-space volume of the evaluated mesh.
fn def_volume(b: &mut Block) {
    b.def("_volume", &["ob"], |d| {
        d.set("_bm", call("bmesh.new", vec![]));
        d.expr(name("_bm").method(
            "from_object",
            vec![
                pos(name("ob")),
                pos(name("bpy").attr("context").method("evaluated_depsgraph_get", vec![])),
            ],
        ));
        d.expr(name("_bm").method("transform", vec![pos(name("ob").attr("matrix_world"))]));
        d.set(
            "_v",
            call(
                "abs",
                vec![pos(
                    name("_bm").method("calc_volume", vec![kw("signed", boolean(false))])
                )],
            ),
        );
        d.expr(name("_bm").method("free", vec![]));
        d.ret(name("_v"));
    });
}

/// `_asset_group(name_prefix)`: an existing node group with that prefix, else appended from the
/// bundled dynamics asset file.
fn def_asset_group(b: &mut Block) {
    b.def("_asset_group", &["name_prefix"], |d| {
        d.set(
            "_ng",
            first_or_none(comp(
                name("g"),
                name("g"),
                name("bpy").attr("data").attr("node_groups"),
                Some(
                    name("g")
                        .attr("name")
                        .method("startswith", vec![pos(name("name_prefix"))]),
                ),
            )),
        );
        d.if_(name("_ng"), |t| {
            t.ret(name("_ng"));
        });
        d.set(
            "_path",
            name("os").attr("path").method(
                "join",
                vec![
                    pos(call("bpy.utils.system_resource", vec![pos(s("DATAFILES"))])),
                    pos(s("assets")),
                    pos(s("nodes")),
                    pos(s(DYN_BLEND)),
                ],
            ),
        );
        d.with_(
            name("bpy")
                .attr("data")
                .attr("libraries")
                .method("load", vec![pos(name("_path")), kw("link", boolean(false))]),
            Some(tuple(vec![name("_src"), name("_dst")])),
            |w| {
                w.assign(
                    name("_dst").attr("node_groups"),
                    comp(
                        name("n"),
                        name("n"),
                        name("_src").attr("node_groups"),
                        Some(name("n").method("startswith", vec![pos(name("name_prefix"))])),
                    )
                    .slice(None, Some(int(1))),
                );
            },
        );
        d.if_(name("_dst").attr("node_groups").not(), |t| {
            t.raise(call(
                "RuntimeError",
                vec![pos(s("asset '").add(name("name_prefix")).add(s(&format!(
                    "' not found in {DYN_BLEND} (needs Blender 5.2+)"
                ))))],
            ));
        });
        d.ret(name("_dst").attr("node_groups").at(int(0)));
    });
}

/// `_set_inputs(mod, values)`: writes geometry-node modifier inputs by display name; a string
/// starting with `@` binds an attribute instead of a value.
fn def_set_inputs(b: &mut Block) {
    b.def("_set_inputs", &["mod", "values"], |d| {
        d.set(
            "_items",
            call(
                "dict",
                vec![pos(comp(
                    tuple(vec![name("i").attr("name"), name("i").attr("identifier")]),
                    name("i"),
                    name("mod")
                        .attr("node_group")
                        .attr("interface")
                        .attr("items_tree"),
                    Some(
                        call(
                            "getattr",
                            vec![pos(name("i")), pos(s("in_out")), pos(s(""))],
                        )
                        .eq(s("INPUT")),
                    ),
                ))],
            ),
        );
        d.for_(
            tuple(vec![name("k"), name("v")]),
            name("values").method("items", vec![]),
            |f| {
                f.set(
                    "_it",
                    call(
                        "getattr",
                        vec![
                            pos(name("mod").attr("properties").attr("inputs")),
                            pos(name("_items").at(name("k"))),
                        ],
                    ),
                );
                f.if_else(
                    call("isinstance", vec![pos(name("v")), pos(name("str"))])
                        .and(name("v").method("startswith", vec![pos(s("@"))])),
                    |t| {
                        t.assign(name("_it").attr("type"), s("ATTRIBUTE"));
                        t.assign(
                            name("_it").attr("attribute_name"),
                            name("v").slice(Some(int(1)), None),
                        );
                    },
                    |e| {
                        e.assign(name("_it").attr("value"), name("v"));
                    },
                );
            },
        );
    });
}

/// Rigid-body settings for the objects of one kind (`ACTIVE` or `PASSIVE`), bound to `var`.
fn rigid_loop(b: &mut Block, o: &Options, var: &str, kind: &str) {
    helpers::select_objects(
        b,
        var,
        if kind == "ACTIVE" {
            &o.active
        } else {
            &o.passive
        },
        &["MESH"],
    );
    b.for_(name("_ob"), name(var), |f| {
        f.if_(name("_ob").attr("rigid_body").identical_none(), |t| {
            t.with_(call("_ctx", vec![pos(name("_ob"))]), None, |w| {
                w.expr(
                    name("bpy")
                        .attr("ops")
                        .attr("rigidbody")
                        .method("object_add", vec![kw("type", s(kind))]),
                );
            });
        });
        f.set("_rb", name("_ob").attr("rigid_body"));
        f.assign(name("_rb").attr("type"), s(kind));
        // A passive convex hull over more than six faces uses the exact mesh instead.
        let shape = if kind == "PASSIVE" && o.shape == "CONVEX_HULL" {
            ternary(
                call("len", vec![pos(name("_ob").attr("data").attr("polygons"))]).gt(int(6)),
                s("MESH"),
                s("CONVEX_HULL"),
            )
        } else {
            s(&o.shape)
        };
        f.assign(name("_rb").attr("collision_shape"), shape);
        f.assign(name("_rb").attr("friction"), float(o.friction));
        f.assign(name("_rb").attr("restitution"), float(o.bounce));
        f.assign(name("_rb").attr("use_margin"), boolean(true));
        f.assign(name("_rb").attr("collision_margin"), float(0.001));
        if kind == "ACTIVE" {
            f.assign(
                name("_rb").attr("mass"),
                call(
                    "max",
                    vec![
                        pos(call("_volume", vec![pos(name("_ob"))]).mul(float(o.density))),
                        pos(float(0.01)),
                    ],
                ),
            );
        }
        f.assign(
            name("_rec").at(name("_ob").attr("name")),
            dict(vec![
                (s("type"), s(kind)),
                (s("shape"), name("_rb").attr("collision_shape")),
                (
                    s("mass"),
                    call("round", vec![pos(name("_rb").attr("mass")), pos(int(3))]),
                ),
            ]),
        );
    });
}

fn rigid_section(b: &mut Block, o: &Options) {
    b.if_(name("_sc").attr("rigidbody_world").identical_none(), |t| {
        t.with_(
            name("bpy")
                .attr("context")
                .method("temp_override", vec![kw("scene", name("_sc"))]),
            None,
            |w| {
                w.expr(
                    name("bpy")
                        .attr("ops")
                        .attr("rigidbody")
                        .method("world_add", vec![]),
                );
            },
        );
    });
    b.set("_rbw", name("_sc").attr("rigidbody_world"));
    b.if_(name("_rbw").attr("collection").identical_none(), |t| {
        t.assign(
            name("_rbw").attr("collection"),
            name("bpy")
                .attr("data")
                .attr("collections")
                .method("new", vec![pos(s("RigidBodyWorld"))]),
        );
    });
    b.assign(
        name("_rbw").attr("point_cache").attr("frame_start"),
        name("_sc").attr("frame_start"),
    );
    b.assign(
        name("_rbw").attr("point_cache").attr("frame_end"),
        name("_sc").attr("frame_end"),
    );
    b.assign(name("_rbw").attr("substeps_per_frame"), int(10));
    b.assign(name("_rbw").attr("solver_iterations"), int(10));
    b.set("_rec", dict(vec![]));
    rigid_loop(b, o, "_act", "ACTIVE");
    rigid_loop(b, o, "_pas", "PASSIVE");
    b.assign(name("_out").at(s("rigid")), name("_rec"));
}

fn cloth_section(b: &mut Block, o: &Options, obj: &str) {
    b.set("_cl", object_named(obj));
    b.set(
        "_m",
        first_or_none(comp(
            name("m"),
            name("m"),
            name("_cl").attr("modifiers"),
            Some(name("m").attr("type").eq(s("CLOTH"))),
        ))
        .or(name("_cl")
            .attr("modifiers")
            .method("new", vec![pos(s("Cloth")), pos(s("CLOTH"))])),
    );
    for (key, value) in CLOTH_KEYS.iter().zip(o.preset.values()) {
        b.assign(name("_m").attr("settings").attr(key), value.expr());
    }
    b.assign(
        name("_m").attr("collision_settings").attr("use_collision"),
        boolean(true),
    );
    b.assign(
        name("_m")
            .attr("collision_settings")
            .attr("use_self_collision"),
        boolean(true),
    );
    b.assign(
        name("_m").attr("collision_settings").attr("distance_min"),
        float(0.005),
    );
    if let Some(pin) = &o.pin {
        b.assign(
            name("_m").attr("settings").attr("vertex_group_mass"),
            s(pin),
        );
    }
    b.assign(
        name("_m").attr("point_cache").attr("frame_start"),
        name("_sc").attr("frame_start"),
    );
    b.assign(
        name("_m").attr("point_cache").attr("frame_end"),
        name("_sc").attr("frame_end"),
    );
    b.assign(
        name("_out").at(s("cloth")),
        dict(vec![
            (s("object"), name("_cl").attr("name")),
            (s("preset"), s(o.preset.name())),
            (s("pin"), o.pin.as_deref().map_or_else(none, s)),
        ]),
    );
}

/// `{k: str(v) for k, v in <pairs>}`.
fn dict_of_str(pairs: Expr) -> Expr {
    call(
        "dict",
        vec![pos(comp(
            tuple(vec![name("k"), call("str", vec![pos(name("v"))])]),
            tuple(vec![name("k"), name("v")]),
            pairs,
            None,
        ))],
    )
}

fn gn_section(b: &mut Block, o: &Options, obj: &str) {
    b.set("_go", object_named(obj));
    b.set("_ng", call("_asset_group", vec![pos(s("Cloth Dynamics"))]));
    b.set(
        "_mod",
        first_or_none(comp(
            name("m"),
            name("m"),
            name("_go").attr("modifiers"),
            Some(
                name("m")
                    .attr("type")
                    .eq(s("NODES"))
                    .and(name("m").attr("node_group").eq(name("_ng"))),
            ),
        ))
        .or(name("_go")
            .attr("modifiers")
            .method("new", vec![pos(s("Cloth Dynamics")), pos(s("NODES"))])),
    );
    b.assign(name("_mod").attr("node_group"), name("_ng"));
    let mut vals: Vec<(Expr, Expr)> = o.set.iter().map(|(k, v)| (s(k), literal(v))).collect();
    if let Some(pin) = &o.pin {
        vals.push((s("Pin Group"), s(&format!("@{pin}"))));
    }
    b.set("_vals", dict(vals));
    if !o.colliders.is_empty() {
        b.set(
            "_col",
            name("bpy")
                .attr("data")
                .attr("collections")
                .method("get", vec![pos(s("Effectors"))])
                .or(name("bpy")
                    .attr("data")
                    .attr("collections")
                    .method("new", vec![pos(s("Effectors"))])),
        );
        b.if_(
            name("_col")
                .attr("name")
                .in_(name("_sc").attr("collection").attr("children"))
                .not(),
            |t| {
                t.expr(
                    name("_sc")
                        .attr("collection")
                        .attr("children")
                        .method("link", vec![pos(name("_col"))]),
                );
            },
        );
        b.assign(name("_vals").at(s("Effectors Collection")), name("_col"));
    }
    b.expr(call(
        "_set_inputs",
        vec![pos(name("_mod")), pos(name("_vals"))],
    ));
    b.assign(
        name("_out").at(s("gn_cloth")),
        dict(vec![
            (s("object"), name("_go").attr("name")),
            (s("group"), name("_ng").attr("name")),
            (
                s("inputs"),
                dict_of_str(name("_vals").method("items", vec![])),
            ),
        ]),
    );
}

fn colliders_section(b: &mut Block, o: &Options) {
    helpers::select_objects(b, "_cols", &o.colliders, &["MESH"]);
    let gn = o.gn_cloth.is_some();
    // Collision modifiers go on colliders for classic cloth, or whenever there is no node cloth.
    let classic = o.cloth.is_some() || !gn;
    if gn {
        b.set("_cg", call("_asset_group", vec![pos(s("Collider"))]));
    }
    b.for_(name("_c"), name("_cols"), |f| {
        if gn {
            let has_collider = call(
                "any",
                vec![pos(comp(
                    name("m")
                        .attr("type")
                        .eq(s("NODES"))
                        .and(name("m").attr("node_group").eq(name("_cg"))),
                    name("m"),
                    name("_c").attr("modifiers"),
                    None,
                ))],
            );
            f.if_(has_collider.not(), |t| {
                t.assign(
                    name("_c")
                        .attr("modifiers")
                        .method("new", vec![pos(s("Collider")), pos(s("NODES"))])
                        .attr("node_group"),
                    name("_cg"),
                );
            });
            f.set(
                "_colx",
                name("bpy")
                    .attr("data")
                    .attr("collections")
                    .at(s("Effectors")),
            );
            f.if_(
                name("_c")
                    .attr("name")
                    .in_(name("_colx").attr("objects"))
                    .not(),
                |t| {
                    t.expr(
                        name("_colx")
                            .attr("objects")
                            .method("link", vec![pos(name("_c"))]),
                    );
                },
            );
        }
        if classic {
            let has_collision = call(
                "any",
                vec![pos(comp(
                    name("m").attr("type").eq(s("COLLISION")),
                    name("m"),
                    name("_c").attr("modifiers"),
                    None,
                ))],
            );
            f.if_(has_collision.not(), |t| {
                t.expr(
                    name("_c")
                        .attr("modifiers")
                        .method("new", vec![pos(s("Collision")), pos(s("COLLISION"))]),
                );
            });
        }
    });
    b.assign(
        name("_out").at(s("colliders")),
        list(o.colliders.iter().map(|c| s(c)).collect()),
    );
}

fn bake_section(b: &mut Block, o: &Options) {
    let names = if o.rigid {
        call("list", vec![pos(name("_rec"))])
    } else {
        list(vec![])
    };
    let mut extra = Vec::new();
    if let Some(c) = &o.cloth {
        extra.push(s(c));
    }
    if let Some(g) = &o.gn_cloth {
        extra.push(s(g));
    }
    b.set(
        "_names",
        if extra.is_empty() {
            names
        } else {
            names.add(list(extra))
        },
    );

    let keyed = o.rigid && o.to_keys;
    b.set("_keyed", if keyed { name("_act") } else { list(vec![]) });
    b.set("_mats", comp(list(vec![]), name("_"), name("_keyed"), None));
    // Step frame by frame: works for point caches and geometry-node simulation zones headless.
    b.for_(
        name("_f"),
        call(
            "range",
            vec![
                pos(name("_sc").attr("frame_start")),
                pos(name("_sc").attr("frame_end").add(int(1))),
            ],
        ),
        |f| {
            f.expr(name("_sc").method("frame_set", vec![pos(name("_f"))]));
            f.for_(
                tuple(vec![name("_i"), name("_o")]),
                call("enumerate", vec![pos(name("_keyed"))]),
                |g| {
                    g.expr(name("_mats").at(name("_i")).method(
                        "append",
                        vec![pos(tuple(vec![
                            name("_f"),
                            name("_o").attr("matrix_world").method("copy", vec![]),
                        ]))],
                    ));
                },
            );
        },
    );
    if keyed {
        // rigidbody.bake_to_keyframes needs a UI context, so keyframe the samples by hand.
        b.if_(name("_keyed"), |t| {
            t.for_(
                tuple(vec![name("_o"), name("_samples")]),
                call("zip", vec![pos(name("_keyed")), pos(name("_mats"))]),
                |f| {
                    f.with_(call("_ctx", vec![pos(name("_o"))]), None, |w| {
                        w.expr(
                            name("bpy")
                                .attr("ops")
                                .attr("rigidbody")
                                .method("object_remove", vec![]),
                        );
                    });
                    f.assign(name("_o").attr("rotation_mode"), s("QUATERNION"));
                    f.for_(
                        tuple(vec![name("_f"), name("_mx")]),
                        name("_samples"),
                        |g| {
                            g.assign(name("_o").attr("matrix_world"), name("_mx"));
                            g.expr(name("_o").method(
                                "keyframe_insert",
                                vec![pos(s("location")), kw("frame", name("_f"))],
                            ));
                            g.expr(name("_o").method(
                                "keyframe_insert",
                                vec![pos(s("rotation_quaternion")), kw("frame", name("_f"))],
                            ));
                        },
                    );
                },
            );
            t.assign(
                name("_out").at(s("baked_to_keyframes")),
                comp(name("_k").attr("name"), name("_k"), name("_keyed"), None),
            );
        });
    }
    b.set("_res", dict(vec![]));
    b.for_(name("_n"), name("_names"), |f| {
        f.set("_ob", object_var("_n"));
        f.set(
            "_ev",
            name("_ob").method(
                "evaluated_get",
                vec![pos(name("bpy")
                    .attr("context")
                    .method("evaluated_depsgraph_get", vec![]))],
            ),
        );
        f.set(
            "_zs",
            ternary(
                name("_ev").attr("type").eq(s("MESH")),
                comp(
                    name("_ev")
                        .attr("matrix_world")
                        .bin("@", name("_v").attr("co"))
                        .attr("z"),
                    name("_v"),
                    name("_ev").attr("data").attr("vertices"),
                    None,
                ),
                list(vec![int(0)]),
            ),
        );
        f.assign(
            name("_res").at(name("_n")),
            dict(vec![
                (
                    s("loc"),
                    comp(
                        call("round", vec![pos(name("_x")), pos(int(3))]),
                        name("_x"),
                        name("_ev").attr("matrix_world").attr("translation"),
                        None,
                    ),
                ),
                (
                    s("min_z"),
                    call(
                        "round",
                        vec![pos(call("min", vec![pos(name("_zs"))])), pos(int(3))],
                    ),
                ),
            ]),
        );
    });
    b.assign(
        name("_out").at(s("final_frame")),
        name("_sc").attr("frame_end"),
    );
    b.assign(name("_out").at(s("result")), name("_res"));
}

/// Blender program: apply the requested rigid, cloth and collider settings, bake, save, emit.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    if o.rigid {
        b.import("bmesh");
    }
    if o.gn_cloth.is_some() {
        b.import("os");
    }
    helpers::object_mode(&mut b);
    if o.rigid {
        helpers::def_ctx(&mut b);
        def_volume(&mut b);
    }
    if o.gn_cloth.is_some() {
        def_asset_group(&mut b);
        def_set_inputs(&mut b);
    }
    b.set("_sc", name("bpy").attr("context").attr("scene"));
    b.set("_out", dict(vec![(s("ok"), boolean(true))]));
    if let Some((lo, hi)) = o.frames {
        b.assign(name("_sc").attr("frame_start"), int(lo));
        b.assign(name("_sc").attr("frame_end"), int(hi));
    }
    if o.rigid {
        rigid_section(&mut b, o);
    }
    if let Some(obj) = &o.cloth {
        cloth_section(&mut b, o, obj);
    }
    if let Some(obj) = &o.gn_cloth {
        gn_section(&mut b, o, obj);
    }
    if !o.colliders.is_empty() {
        colliders_section(&mut b, o);
    }
    if o.bake {
        bake_section(&mut b, o);
    }
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("_out").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("_out"))]));
    b
}

/// `sim-setup` entry: validate the options, then run the Blender program.
pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    check(o)?;
    blender::execute(program(o), blend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_entries_need_a_value_separator() -> anyhow::Result<()> {
        assert_eq!(
            parse_set("Bendiness=0.5")?,
            ("Bendiness".to_owned(), "0.5".to_owned())
        );
        assert!(parse_set("Bendiness").is_err());
        Ok(())
    }

    #[test]
    fn unknown_preset_and_shape_are_rejected() {
        assert!(Preset::parse("wool").is_err());
        let o = Options {
            rigid: true,
            active: vec![],
            passive: vec![],
            shape: "TORUS".to_owned(),
            density: 500.0,
            friction: 0.5,
            bounce: 0.1,
            cloth: None,
            preset: Preset::Cotton,
            pin: None,
            colliders: vec![],
            gn_cloth: None,
            set: vec![],
            frames: None,
            bake: false,
            to_keys: false,
            save: None,
        };
        assert!(check(&o).is_err());
    }
}
