//! Storm lightning (port of `blender-weather-fx/scripts/lightning.py`): keyed multi-stroke flashes,
//! a cloud-lit flash light, an optional branching emissive bolt and a sky flash on the world.
//! Everything is `ENV_Storm_*`; re-running replaces it. Times are in frames of the scene fps.

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, pos, s, ternary, tuple,
};

/// Prefix of every object, light, curve and material this tool owns; re-running replaces them.
const PREFIX: &str = "ENV_Storm_";

#[derive(Debug, Clone)]
pub struct Options {
    pub flashes: i64,
    /// Explicit flash start frames; empty spreads `flashes` randomly over the scene.
    pub frames: Vec<i64>,
    pub strokes: i64,
    /// Strike point on the ground plane; default: in view, far off the camera.
    pub at: Option<(f64, f64)>,
    pub distance: f64,
    pub height: f64,
    pub strength: f64,
    pub bolt: bool,
    pub sky: bool,
    pub seed: i64,
    pub save: Option<String>,
}

/// `_clear()`: removes this tool's previous objects and the data they leave without users.
fn def_clear(b: &mut Block) {
    b.def("_clear", &[], |d| {
        let owned = comp(
            name("o"),
            name("o"),
            name("bpy").attr("data").attr("objects"),
            Some(
                name("o")
                    .attr("name")
                    .method("startswith", vec![pos(s(PREFIX))]),
            ),
        );
        d.for_(name("o"), owned, |f| {
            f.set("data", name("o").attr("data"));
            f.expr(
                name("bpy")
                    .attr("data")
                    .attr("objects")
                    .method("remove", vec![pos(name("o"))]),
            );
            f.for_(
                name("coll"),
                tuple(vec![
                    name("bpy").attr("data").attr("lights"),
                    name("bpy").attr("data").attr("curves"),
                ]),
                |g| {
                    g.if_(
                        name("data")
                            .not_identical_none()
                            .and(name("data").attr("name").in_(name("coll")))
                            .and(
                                name("coll")
                                    .at(name("data").attr("name"))
                                    .attr("users")
                                    .eq(int(0)),
                            ),
                        |h| {
                            h.expr(name("coll").method(
                                "remove",
                                vec![pos(name("coll").at(name("data").attr("name")))],
                            ));
                            h.brk();
                        },
                    );
                },
            );
        });
        d.set(
            "m",
            name("bpy")
                .attr("data")
                .attr("materials")
                .method("get", vec![pos(s("ENV_Storm_Bolt"))]),
        );
        d.if_(name("m"), |f| {
            f.expr(
                name("bpy")
                    .attr("data")
                    .attr("materials")
                    .method("remove", vec![pos(name("m"))]),
            );
        });
    });
}

/// `_bolt_points(rng, top, bottom, depth, jag)`: midpoint displacement between top and bottom.
fn def_bolt_points(b: &mut Block) {
    b.def(
        "_bolt_points",
        &["rng", "top", "bottom", "depth", "jag"],
        |d| {
            d.set("pts", list(vec![name("top"), name("bottom")]));
            d.for_(name("lvl"), call("range", vec![pos(name("depth"))]), |f| {
                f.set("out", list(vec![name("pts").at(int(0))]));
                f.for_(
                    tuple(vec![name("a"), name("b")]),
                    call(
                        "zip",
                        vec![pos(name("pts")), pos(name("pts").slice(Some(int(1)), None))],
                    ),
                    |g| {
                        g.set("seg", name("b").sub(name("a")).attr("length"));
                        let gauss =
                            |sd: Expr| name("rng").method("gauss", vec![pos(int(0)), pos(sd)]);
                        let offset = call(
                            "Vector",
                            vec![pos(tuple(vec![
                                gauss(int(1)),
                                gauss(int(1)),
                                gauss(float(0.3)),
                            ]))],
                        );
                        g.set(
                            "mid",
                            name("a")
                                .add(name("b"))
                                .div(int(2))
                                .add(offset.mul(name("seg")).mul(name("jag"))),
                        );
                        g.aug(name("out"), "+", list(vec![name("mid"), name("b")]));
                    },
                );
                f.set("pts", name("out"));
            });
            d.ret(name("pts"));
        },
    );
}

/// `_curve(name, polylines, radii, mat, col)`: a tapered poly-spline bevelled curve object.
fn def_curve(b: &mut Block) {
    b.def(
        "_curve",
        &["name", "polylines", "radii", "mat", "col"],
        |d| {
            d.set(
                "cu",
                name("bpy")
                    .attr("data")
                    .attr("curves")
                    .method("new", vec![pos(name("name")), pos(s("CURVE"))]),
            );
            d.assign(name("cu").attr("dimensions"), s("3D"));
            d.assign(name("cu").attr("bevel_depth"), float(1.0));
            d.assign(name("cu").attr("bevel_resolution"), int(0));
            d.for_(
                tuple(vec![name("pts"), name("r")]),
                call("zip", vec![pos(name("polylines")), pos(name("radii"))]),
                |f| {
                    f.set(
                        "sp",
                        name("cu")
                            .attr("splines")
                            .method("new", vec![pos(s("POLY"))]),
                    );
                    f.expr(name("sp").attr("points").method(
                        "add",
                        vec![pos(call("len", vec![pos(name("pts"))]).sub(int(1)))],
                    ));
                    f.for_(
                        tuple(vec![name("i"), name("p")]),
                        call("enumerate", vec![pos(name("pts"))]),
                        |g| {
                            let last = call(
                                "max",
                                vec![
                                    pos(call("len", vec![pos(name("pts"))]).sub(int(1))),
                                    pos(int(1)),
                                ],
                            );
                            g.set("taper", float(1.0).sub(float(0.6).mul(name("i")).div(last)));
                            g.assign(
                                name("sp").attr("points").at(name("i")).attr("co"),
                                tuple(vec![
                                    name("p").at(int(0)),
                                    name("p").at(int(1)),
                                    name("p").at(int(2)),
                                    float(1.0),
                                ]),
                            );
                            g.assign(
                                name("sp").attr("points").at(name("i")).attr("radius"),
                                name("r").mul(name("taper")),
                            );
                        },
                    );
                },
            );
            d.expr(
                name("cu")
                    .attr("materials")
                    .method("append", vec![pos(name("mat"))]),
            );
            d.set(
                "ob",
                name("bpy")
                    .attr("data")
                    .attr("objects")
                    .method("new", vec![pos(name("name")), pos(name("cu"))]),
            );
            d.assign(name("ob").attr("visible_shadow"), boolean(false));
            d.expr(
                name("col")
                    .attr("objects")
                    .method("link", vec![pos(name("ob"))]),
            );
            d.ret(name("ob"));
        },
    );
}

/// `_envelope(rng, starts, strokes, fps)`: `{frame: intensity 0..1}`. Each stroke is a peak, 20%
/// the next frame, 5% after that; strokes are ~50 ms apart.
fn def_envelope(b: &mut Block) {
    b.def("_envelope", &["rng", "starts", "strokes", "fps"], |d| {
        d.set("env", dict(vec![]));
        d.set(
            "gap",
            call(
                "max",
                vec![
                    pos(int(2)),
                    pos(call("round", vec![pos(float(0.05).mul(name("fps")))])),
                ],
            ),
        );
        d.for_(name("s"), name("starts"), |f| {
            f.set("t", name("s"));
            f.for_(name("k"), call("range", vec![pos(name("strokes"))]), |g| {
                g.set(
                    "peak",
                    ternary(
                        name("k").eq(int(0)),
                        float(1.0),
                        name("rng").method("uniform", vec![pos(float(0.5)), pos(float(0.9))]),
                    ),
                );
                g.for_(
                    tuple(vec![name("dt"), name("v")]),
                    tuple(vec![
                        tuple(vec![int(0), name("peak")]),
                        tuple(vec![int(1), name("peak").mul(float(0.2))]),
                        tuple(vec![int(2), name("peak").mul(float(0.05))]),
                    ]),
                    |h| {
                        h.assign(
                            name("env").at(name("t").add(name("dt"))),
                            call(
                                "max",
                                vec![
                                    pos(name("env").method(
                                        "get",
                                        vec![pos(name("t").add(name("dt"))), pos(float(0.0))],
                                    )),
                                    pos(name("v")),
                                ],
                            ),
                        );
                    },
                );
                g.aug(
                    name("t"),
                    "+",
                    name("gap")
                        .add(name("rng").method("randint", vec![pos(int(0)), pos(name("gap"))])),
                );
            });
            f.expr(name("env").method(
                "setdefault",
                vec![pos(name("s").sub(int(1))), pos(float(0.0))],
            ));
            f.expr(name("env").method(
                "setdefault",
                vec![pos(name("t").add(int(2))), pos(float(0.0))],
            ));
        });
        d.ret(call(
            "dict",
            vec![pos(call(
                "sorted",
                vec![pos(name("env").method("items", vec![]))],
            ))],
        ));
    });
}

/// Keyframes `owner.prop` at each frame of `env`, set to `value(v)` there.
fn key_each(b: &mut Block, owner: Expr, prop: &str, value: impl Fn(Expr) -> Expr) {
    b.for_(
        tuple(vec![name("f"), name("v")]),
        name("env").method("items", vec![]),
        |f| {
            f.assign(owner.clone().attr(prop), value(name("v")));
            f.expr(owner.clone().method(
                "keyframe_insert",
                vec![pos(s(prop)), kw("frame", name("f"))],
            ));
        },
    );
}

pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.import("math");
    b.import("random");
    b.import_from("mathutils", &["Vector"]);
    def_clear(&mut b);
    def_bolt_points(&mut b);
    def_curve(&mut b);
    def_envelope(&mut b);

    helpers::object_mode(&mut b);
    b.set("rng", call("random.Random", vec![pos(int(o.seed))]));
    b.set("sc", name("bpy").attr("context").attr("scene"));
    b.set(
        "fps",
        name("sc")
            .attr("render")
            .attr("fps")
            .div(name("sc").attr("render").attr("fps_base")),
    );
    b.set("strength", float(o.strength));
    b.set("height", float(o.height));
    b.set("distance", float(o.distance));

    if o.frames.is_empty() {
        b.set(
            "span",
            call(
                "max",
                vec![
                    pos(name("sc")
                        .attr("frame_end")
                        .sub(name("sc").attr("frame_start"))
                        .sub(int(12))),
                    pos(int(1)),
                ],
            ),
        );
        let start = name("sc").attr("frame_start").add(int(4)).add(call(
            "int",
            vec![pos(name("span")
                .mul(
                    name("i")
                        .add(name("rng").method("uniform", vec![pos(float(0.2)), pos(float(0.8))])),
                )
                .div(int(o.flashes)))],
        ));
        b.set(
            "starts",
            call(
                "sorted",
                vec![pos(comp(
                    start,
                    name("i"),
                    call("range", vec![pos(int(o.flashes))]),
                    None,
                ))],
            ),
        );
    } else {
        b.set("starts", list(o.frames.iter().map(|f| int(*f)).collect()));
    }
    b.set(
        "env",
        call(
            "_envelope",
            vec![
                pos(name("rng")),
                pos(name("starts")),
                pos(int(o.strokes)),
                pos(name("fps")),
            ],
        ),
    );
    b.expr(call("_clear", vec![]));

    b.set(
        "col",
        name("bpy")
            .attr("data")
            .attr("collections")
            .method("get", vec![pos(s("ENV_Weather"))])
            .or(name("bpy")
                .attr("data")
                .attr("collections")
                .method("new", vec![pos(s("ENV_Weather"))])),
    );
    b.if_(
        name("col")
            .attr("name")
            .in_(name("sc").attr("collection").attr("children"))
            .not(),
        |f| {
            f.expr(
                name("sc")
                    .attr("collection")
                    .attr("children")
                    .method("link", vec![pos(name("col"))]),
            );
        },
    );

    b.set("cam", name("sc").attr("camera"));
    match o.at {
        Some((x, y)) => {
            b.set(
                "strike",
                call(
                    "Vector",
                    vec![pos(tuple(vec![float(x), float(y), float(0.0)]))],
                ),
            );
        }
        None => {
            b.if_else(
                name("cam"),
                |t| {
                    let rot = |v: Expr| {
                        name("cam")
                            .attr("matrix_world")
                            .method("to_quaternion", vec![])
                            .bin("@", v)
                    };
                    t.set(
                        "fwd",
                        rot(call(
                            "Vector",
                            vec![pos(tuple(vec![int(0), int(0), int(-1)]))],
                        )),
                    );
                    t.set(
                        "side",
                        rot(call(
                            "Vector",
                            vec![pos(tuple(vec![int(1), int(0), int(0)]))],
                        )),
                    );
                    t.assign(name("fwd").attr("z"), int(0));
                    t.assign(name("side").attr("z"), int(0));
                    t.set(
                        "strike",
                        name("cam")
                            .attr("matrix_world")
                            .attr("translation")
                            .add(
                                name("fwd")
                                    .method("normalized", vec![])
                                    .mul(name("distance")),
                            )
                            .add(
                                name("side")
                                    .method("normalized", vec![])
                                    .mul(name("distance"))
                                    .mul(float(0.25)),
                            ),
                    );
                    t.assign(name("strike").attr("z"), float(0.0));
                },
                |f| {
                    f.set(
                        "strike",
                        call(
                            "Vector",
                            vec![pos(tuple(vec![int(0), name("distance"), int(0)]))],
                        ),
                    );
                },
            );
        }
    }

    // Flash light: diffuse cloud light from the strike direction, scaled from the sun/moon key.
    b.set(
        "key",
        helpers::first_or_none(comp(
            name("o"),
            name("o"),
            name("bpy").attr("data").attr("objects"),
            Some(
                name("o")
                    .attr("name")
                    .in_(tuple(vec![s("ENV_Mood_Sun"), s("ENV_Mood_Moon")])),
            ),
        )),
    );
    b.set(
        "base",
        call(
            "max",
            vec![
                pos(ternary(
                    name("key"),
                    name("key").attr("data").attr("energy").mul(float(2.5)),
                    float(2.0),
                )),
                pos(float(1.0)),
            ],
        )
        .mul(name("strength")),
    );
    b.set(
        "ld",
        name("bpy")
            .attr("data")
            .attr("lights")
            .method("new", vec![pos(s("ENV_Storm_Flash")), pos(s("SUN"))]),
    );
    b.assign(
        name("ld").attr("color"),
        tuple(vec![float(0.78), float(0.84), float(1.0)]),
    );
    b.assign(
        name("ld").attr("angle"),
        call("math.radians", vec![pos(int(12))]),
    );
    b.set(
        "lo",
        name("bpy")
            .attr("data")
            .attr("objects")
            .method("new", vec![pos(s("ENV_Storm_Flash")), pos(name("ld"))]),
    );
    b.set(
        "to_strike",
        name("strike")
            .add(call(
                "Vector",
                vec![pos(tuple(vec![
                    int(0),
                    int(0),
                    name("height").mul(float(0.6)),
                ]))],
            ))
            .method("normalized", vec![]),
    );
    b.assign(
        name("lo").attr("rotation_euler"),
        name("to_strike")
            .neg()
            .method("to_track_quat", vec![pos(s("-Z")), pos(s("Y"))])
            .method("to_euler", vec![]),
    );
    b.expr(
        name("col")
            .attr("objects")
            .method("link", vec![pos(name("lo"))]),
    );

    b.set(
        "prefs",
        name("bpy").attr("context").attr("preferences").attr("edit"),
    );
    b.set(
        "keep",
        name("prefs").attr("keyframe_new_interpolation_type"),
    );
    b.assign(
        name("prefs").attr("keyframe_new_interpolation_type"),
        s("LINEAR"),
    );
    let bolt = o.bolt;
    let sky = o.sky;
    let save = o.save.clone();
    b.try_finally(
        |t| {
            key_each(t, name("ld"), "energy", |v| name("base").mul(v));
            t.set(
                "res",
                dict(vec![
                    (s("ok"), boolean(true)),
                    (s("flash_frames"), name("starts")),
                    (s("keys"), call("len", vec![pos(name("env"))])),
                    (s("light"), name("lo").attr("name")),
                    (
                        s("peak_strength"),
                        call("round", vec![pos(name("base")), pos(int(3))]),
                    ),
                    (
                        s("strike"),
                        comp(
                            call("round", vec![pos(name("x")), pos(int(1))]),
                            name("x"),
                            call("list", vec![pos(name("strike"))]),
                            None,
                        ),
                    ),
                ]),
            );
            if bolt {
                emit_bolt(t);
            }
            if sky {
                emit_sky(t);
            }
        },
        |f| {
            f.assign(
                name("prefs").attr("keyframe_new_interpolation_type"),
                name("keep"),
            );
        },
    );

    if let Some(path) = &save {
        helpers::save_blend(&mut b, path);
        b.assign(name("res").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("res"))]));
    b
}

/// Branching emissive bolt: a main polyline from the cloud to the strike plus four side branches.
fn emit_bolt(b: &mut Block) {
    b.set(
        "mat",
        name("bpy")
            .attr("data")
            .attr("materials")
            .method("new", vec![pos(s("ENV_Storm_Bolt"))]),
    );
    b.set("nt", name("mat").attr("node_tree"));
    b.expr(name("nt").attr("nodes").method("clear", vec![]));
    b.set(
        "em",
        name("nt")
            .attr("nodes")
            .method("new", vec![pos(s("ShaderNodeEmission"))]),
    );
    b.assign(
        name("em")
            .attr("inputs")
            .at(s("Color"))
            .attr("default_value"),
        tuple(vec![float(0.8), float(0.86), float(1.0), int(1)]),
    );
    b.set(
        "out",
        name("nt")
            .attr("nodes")
            .method("new", vec![pos(s("ShaderNodeOutputMaterial"))]),
    );
    b.expr(name("nt").attr("links").method(
        "new",
        vec![
            pos(name("em").attr("outputs").at(int(0))),
            pos(name("out").attr("inputs").at(s("Surface"))),
        ],
    ));
    let jitter =
        |edge: f64| name("rng").method("uniform", vec![pos(float(-edge)), pos(float(edge))]);
    b.set(
        "top",
        name("strike").add(call(
            "Vector",
            vec![pos(tuple(vec![
                jitter(0.2).mul(name("height")),
                jitter(0.2).mul(name("height")),
                name("height"),
            ]))],
        )),
    );
    b.set(
        "main",
        call(
            "_bolt_points",
            vec![
                pos(name("rng")),
                pos(name("top")),
                pos(name("strike")),
                pos(int(7)),
                pos(float(0.12)),
            ],
        ),
    );
    b.set("lines", list(vec![name("main")]));
    b.set("radii", list(vec![name("height").mul(float(0.0012))]));
    b.for_(name("_b"), call("range", vec![pos(int(4))]), |f| {
        f.set(
            "i",
            name("rng").method(
                "randint",
                vec![
                    pos(call("len", vec![pos(name("main"))]).floordiv(int(8))),
                    pos(call("len", vec![pos(name("main"))]).floordiv(int(2))),
                ],
            ),
        );
        f.set("a", name("main").at(name("i")));
        let wander =
            |lo: f64, hi: f64| name("rng").method("uniform", vec![pos(float(lo)), pos(float(hi))]);
        f.set(
            "end",
            name("a").add(call(
                "Vector",
                vec![pos(tuple(vec![
                    wander(-1.0, 1.0).mul(name("height")).mul(float(0.25)),
                    wander(-1.0, 1.0).mul(name("height")).mul(float(0.25)),
                    wander(0.15, 0.4).neg().mul(name("height")),
                ]))],
            )),
        );
        f.expr(name("lines").method(
            "append",
            vec![pos(call(
                "_bolt_points",
                vec![
                    pos(name("rng")),
                    pos(name("a")),
                    pos(name("end")),
                    pos(int(5)),
                    pos(float(0.12)),
                ],
            ))],
        ));
        f.expr(name("radii").method(
            "append",
            vec![pos(name("radii").at(int(0)).mul(float(0.45)))],
        ));
    });
    b.set(
        "bo",
        call(
            "_curve",
            vec![
                pos(s("ENV_Storm_Bolt")),
                pos(name("lines")),
                pos(name("radii")),
                pos(name("mat")),
                pos(name("col")),
            ],
        ),
    );
    b.set("strength_sock", name("em").attr("inputs").at(s("Strength")));
    key_each(b, name("strength_sock"), "default_value", |v| {
        float(400.0).mul(v).mul(name("strength"))
    });
    b.assign(name("res").at(s("bolt")), name("bo").attr("name"));
}

/// Sky flash: the world background strength swells with each stroke, then returns to its base.
fn emit_sky(b: &mut Block) {
    b.set("w", name("sc").attr("world"));
    b.if_(name("w").and(name("w").attr("node_tree")), |t| {
        t.set(
            "bg",
            helpers::first_or_none(comp(
                name("n"),
                name("n"),
                name("w").attr("node_tree").attr("nodes"),
                Some(name("n").attr("type").eq(s("BACKGROUND"))),
            )),
        );
        t.if_(
            name("bg").not_identical_none().and(
                name("bg")
                    .attr("inputs")
                    .at(s("Strength"))
                    .attr("is_linked")
                    .not(),
            ),
            |u| {
                let strength_in = || name("bg").attr("inputs").at(s("Strength"));
                u.set("s0", strength_in().attr("default_value"));
                key_each(u, strength_in(), "default_value", |v| {
                    name("s0").mul(int(1).add(int(3).mul(v).mul(name("strength"))))
                });
                u.assign(strength_in().attr("default_value"), name("s0"));
                u.assign(name("res").at(s("sky_flash")), name("w").attr("name"));
            },
        );
    });
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    blender::execute(program(o), blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    fn base() -> Options {
        Options {
            flashes: 2,
            frames: vec![],
            strokes: 3,
            at: None,
            distance: 300.0,
            height: 450.0,
            strength: 1.0,
            bolt: true,
            sky: true,
            seed: 0,
            save: None,
        }
    }

    #[test]
    fn default_run_builds_bolt_sky_and_keyed_flash_light() {
        let src = render(&program(&base()));
        assert!(src.contains("rng = random.Random(0)"));
        assert!(src.contains("def _bolt_points(rng, top, bottom, depth, jag):"));
        assert!(src.contains("'ShaderNodeEmission'"));
        assert!(src.contains("ld.keyframe_insert('energy', frame=f)"));
        assert!(src.contains("res['bolt'] = bo.name"));
        assert!(src.contains("res['sky_flash'] = w.name"));
        assert!(!src.contains("res['saved']"));
    }

    #[test]
    fn explicit_frames_replace_random_spread_and_flags_drop_bolt_and_sky() {
        let src = render(&program(&Options {
            frames: vec![40, 90],
            bolt: false,
            sky: false,
            ..base()
        }));
        assert!(src.contains("starts = [40, 90]"));
        assert!(!src.contains("uniform(0.2, 0.8)"));
        assert!(!src.contains("ShaderNodeEmission"));
        assert!(!src.contains("sky_flash"));
    }

    #[test]
    fn fixed_strike_skips_camera_branch_and_save_records_path() {
        let src = render(&program(&Options {
            at: Some((12.5, -3.0)),
            save: Some("//storm.blend".into()),
            ..base()
        }));
        assert!(src.contains("strike = Vector((12.5, -3.0, 0.0))"));
        assert!(!src.contains("to_quaternion"));
        assert!(src.contains("res['saved'] = '//storm.blend'"));
    }
}
