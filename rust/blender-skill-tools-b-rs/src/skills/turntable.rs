//! Look-dev scene (port of `blender-lighting-lookdev/scripts/turntable.py`): framed camera, light
//! rig (studio 3-point / HDRI / both), optional cyclorama backdrop, and a looping turntable where
//! camera, lights and backdrop orbit a pivot while the asset stays untouched.

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s, ternary,
    tuple,
};

/// Prefix of every object this tool owns; re-running replaces them.
const PREFIX: &str = "LD_";

/// Object types a look-dev asset may be made of.
const ASSET_TYPES: [&str; 5] = ["MESH", "CURVE", "FONT", "CURVES", "ARMATURE"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Rig {
    Studio,
    Hdri,
    Both,
}

impl Rig {
    /// The three studio area lights are added.
    fn has_studio(self) -> bool {
        matches!(self, Rig::Studio | Rig::Both)
    }

    /// The world background may take an environment texture.
    fn has_env(self) -> bool {
        matches!(self, Rig::Hdri | Rig::Both)
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub objects: Vec<String>,
    pub rig: Rig,
    pub hdri: Option<String>,
    pub hdri_strength: f64,
    pub frames: i64,
    pub lens: f64,
    pub backdrop: bool,
    pub elevation: f64,
    pub save: Option<String>,
}

impl Options {
    /// The environment texture is used only when the rig takes HDRI and a path was given.
    fn uses_hdri(&self) -> bool {
        self.rig.has_env() && self.hdri.is_some()
    }

    /// Lights added by the rig: studio area lights plus the HDRI world.
    fn light_count(&self) -> i64 {
        (if self.rig.has_studio() { 3 } else { 0 }) + i64::from(self.uses_hdri())
    }

    /// Keyframes exist only for a loop of at least two frames.
    fn animated(&self) -> bool {
        self.frames > 1
    }
}

/// `_node(tree, type_)`: first node of `type_`, or None. Names are localized, so never by name.
fn def_node(b: &mut Block) {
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
}

/// `_bounds(obs)`: world-space min and max corners over every object's bounding box.
fn def_bounds(b: &mut Block) {
    b.def("_bounds", &["obs"], |d| {
        d.expr(
            name("bpy")
                .attr("context")
                .attr("view_layer")
                .method("update", vec![]),
        );
        d.set("_pts", list(vec![]));
        d.for_(name("o"), name("obs"), |f| {
            f.for_(name("c"), name("o").attr("bound_box"), |g| {
                g.expr(name("_pts").method(
                    "append",
                    vec![pos(name("o").attr("matrix_world").bin(
                        "@",
                        call("Vector", vec![pos(name("c"))]),
                    ))],
                ));
            });
        });
        let axis_of = |a: &str, f: &str| {
            call(
                f,
                vec![pos(comp(name("p").attr(a), name("p"), name("_pts"), None))],
            )
        };
        d.ret(tuple(vec![
            call(
                "Vector",
                vec![pos(tuple(vec![
                    axis_of("x", "min"),
                    axis_of("y", "min"),
                    axis_of("z", "min"),
                ]))],
            ),
            call(
                "Vector",
                vec![pos(tuple(vec![
                    axis_of("x", "max"),
                    axis_of("y", "max"),
                    axis_of("z", "max"),
                ]))],
            ),
        ]));
    });
}

/// `_clear()`: removes this tool's previous objects and any data left without users.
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
            f.if_(
                name("data")
                    .not_identical_none()
                    .and(name("data").attr("users").eq(int(0))),
                |g| {
                    let colls = tuple(vec![
                        name("bpy").attr("data").attr("lights"),
                        name("bpy").attr("data").attr("cameras"),
                        name("bpy").attr("data").attr("meshes"),
                    ]);
                    g.for_(name("coll"), colls, |h| {
                        h.if_(
                            name("data")
                                .attr("name")
                                .in_(name("coll"))
                                .and(name("coll").at(name("data").attr("name")).eq(name("data"))),
                            |k| {
                                k.expr(name("coll").method("remove", vec![pos(name("data"))]));
                                k.brk();
                            },
                        );
                    });
                },
            );
        });
    });
}

/// `_area(name, power, size, loc, target, col)`: a white disk area light aimed at `target`.
fn def_area(b: &mut Block) {
    b.def(
        "_area",
        &["name", "power", "size", "loc", "target", "col"],
        |d| {
            d.set(
                "ld",
                name("bpy").attr("data").attr("lights").method(
                    "new",
                    vec![pos(s(PREFIX).add(name("name"))), pos(s("AREA"))],
                ),
            );
            d.assign(name("ld").attr("energy"), name("power"));
            d.assign(name("ld").attr("size"), name("size"));
            d.assign(
                name("ld").attr("color"),
                tuple(vec![float(1.0), float(1.0), float(1.0)]),
            );
            d.assign(name("ld").attr("shape"), s("DISK"));
            d.set(
                "lo",
                name("bpy").attr("data").attr("objects").method(
                    "new",
                    vec![pos(s(PREFIX).add(name("name"))), pos(name("ld"))],
                ),
            );
            d.assign(name("lo").attr("location"), name("loc"));
            d.assign(
                name("lo").attr("rotation_euler"),
                name("target")
                    .sub(call("Vector", vec![pos(name("loc"))]))
                    .method("to_track_quat", vec![pos(s("-Z")), pos(s("Y"))])
                    .method("to_euler", vec![]),
            );
            d.expr(
                name("col")
                    .attr("objects")
                    .method("link", vec![pos(name("lo"))]),
            );
            d.ret(name("lo"));
        },
    );
}

/// `_backdrop(lo, hi, col)`: a bevelled grey cyclorama sweep behind the asset.
fn def_backdrop(b: &mut Block) {
    b.def("_backdrop", &["lo", "hi", "col"], |d| {
        let span = call(
            "max",
            vec![
                pos(name("hi").attr("x").sub(name("lo").attr("x"))),
                pos(name("hi").attr("y").sub(name("lo").attr("y"))),
                pos(name("hi").attr("z").sub(name("lo").attr("z"))),
            ],
        );
        d.set("w", span.mul(int(6)));
        d.set("h", name("w").div(int(2)));
        d.set("bm", call("bmesh.new", vec![]));
        let vert = |x: Expr, y: Expr, z: Expr| {
            name("bm")
                .attr("verts")
                .method("new", vec![pos(tuple(vec![x, y, z]))])
        };
        d.set("a", vert(name("h").neg(), name("h").neg(), int(0)));
        d.set("b_", vert(name("h"), name("h").neg(), int(0)));
        d.set("c", vert(name("h"), name("h"), int(0)));
        d.set("d_", vert(name("h").neg(), name("h"), int(0)));
        d.set("e", vert(name("h"), name("h"), name("w").mul(float(0.6))));
        d.set(
            "f",
            vert(name("h").neg(), name("h"), name("w").mul(float(0.6))),
        );
        d.expr(name("bm").attr("faces").method(
            "new",
            vec![pos(tuple(vec![
                name("a"),
                name("b_"),
                name("c"),
                name("d_"),
            ]))],
        ));
        d.expr(name("bm").attr("faces").method(
            "new",
            vec![pos(tuple(vec![
                name("d_"),
                name("c"),
                name("e"),
                name("f"),
            ]))],
        ));
        d.set(
            "me",
            name("bpy")
                .attr("data")
                .attr("meshes")
                .method("new", vec![pos(s(PREFIX).add(s("Backdrop")))]),
        );
        d.expr(name("bm").method("to_mesh", vec![pos(name("me"))]));
        d.expr(name("bm").method("free", vec![]));
        d.set(
            "ob",
            name("bpy").attr("data").attr("objects").method(
                "new",
                vec![pos(s(PREFIX).add(s("Backdrop"))), pos(name("me"))],
            ),
        );
        let mid = |axis: &str| name("lo").attr(axis).add(name("hi").attr(axis)).div(int(2));
        d.assign(
            name("ob").attr("location"),
            tuple(vec![mid("x"), mid("y"), name("lo").attr("z")]),
        );
        d.set(
            "bev",
            name("ob")
                .attr("modifiers")
                .method("new", vec![pos(s("Curve")), pos(s("BEVEL"))]),
        );
        d.assign(name("bev").attr("width"), name("w").mul(float(0.25)));
        d.assign(name("bev").attr("segments"), int(16));
        d.assign(name("bev").attr("limit_method"), s("ANGLE"));
        d.for_(name("p"), name("me").attr("polygons"), |f| {
            f.assign(name("p").attr("use_smooth"), boolean(true));
        });
        d.set(
            "mat",
            name("bpy")
                .attr("data")
                .attr("materials")
                .method("new", vec![pos(s(PREFIX).add(s("Backdrop")))]),
        );
        d.set(
            "bsdf",
            call(
                "_node",
                vec![
                    pos(name("mat").attr("node_tree")),
                    pos(s("BSDF_PRINCIPLED")),
                ],
            ),
        );
        d.assign(
            name("bsdf")
                .attr("inputs")
                .at(s("Base Color"))
                .attr("default_value"),
            tuple(vec![float(0.18), float(0.18), float(0.18), int(1)]),
        );
        d.assign(
            name("bsdf")
                .attr("inputs")
                .at(s("Roughness"))
                .attr("default_value"),
            float(0.8),
        );
        d.expr(
            name("me")
                .attr("materials")
                .method("append", vec![pos(name("mat"))]),
        );
        d.expr(
            name("col")
                .attr("objects")
                .method("link", vec![pos(name("ob"))]),
        );
        d.ret(name("ob"));
    });
}

/// `_fcurves(ob)`: F-curves of the pivot's action, via the slotted channelbag API.
fn def_fcurves(b: &mut Block) {
    b.def("_fcurves", &["ob"], |d| {
        d.import_from("bpy_extras", &["anim_utils"]);
        d.set("ad", name("ob").attr("animation_data"));
        d.set(
            "cb",
            name("anim_utils").method(
                "action_get_channelbag_for_slot",
                vec![
                    pos(name("ad").attr("action")),
                    pos(name("ad").attr("action_slot")),
                ],
            ),
        );
        d.ret(ternary(
            name("cb"),
            call("list", vec![pos(name("cb").attr("fcurves"))]),
            list(vec![]),
        ));
    });
}

/// Studio light position `center + Vector((sin a cos e, -cos a cos e, sin e)) * d`, angles in degrees.
fn studio_light_loc(az: i64, elv: i64) -> Expr {
    let a = || call("math.radians", vec![pos(int(az))]);
    let e = || call("math.radians", vec![pos(int(elv))]);
    let dir = tuple(vec![
        call("math.sin", vec![pos(a())]).mul(call("math.cos", vec![pos(e())])),
        call("math.cos", vec![pos(a())])
            .mul(call("math.cos", vec![pos(e())]))
            .neg(),
        call("math.sin", vec![pos(e())]),
    ]);
    name("center").add(call("Vector", vec![pos(dir)]).mul(name("d")))
}

pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.import("math");
    b.import("bmesh");
    b.import_from("mathutils", &["Vector"]);
    def_node(&mut b);
    def_bounds(&mut b);
    def_clear(&mut b);
    def_area(&mut b);
    if o.backdrop {
        def_backdrop(&mut b);
    }
    if o.animated() {
        def_fcurves(&mut b);
    }

    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "obs", &o.objects, &ASSET_TYPES);
    b.expr(call("_clear", vec![]));
    b.set("sc", name("bpy").attr("context").attr("scene"));
    b.set(
        "col",
        name("bpy")
            .attr("data")
            .attr("collections")
            .method("get", vec![pos(s("LD_Lookdev"))])
            .or(name("bpy")
                .attr("data")
                .attr("collections")
                .method("new", vec![pos(s("LD_Lookdev"))])),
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
    b.assign(
        tuple(vec![name("lo"), name("hi")]),
        call("_bounds", vec![pos(name("obs"))]),
    );
    b.set("center", name("lo").add(name("hi")).div(int(2)));
    b.set(
        "radius",
        call(
            "max",
            vec![
                pos(name("hi").sub(name("lo")).attr("length").div(int(2))),
                pos(float(1e-3)),
            ],
        ),
    );
    b.set(
        "pivot",
        name("bpy")
            .attr("data")
            .attr("objects")
            .method("new", vec![pos(s("LD_Pivot")), pos(none())]),
    );
    b.assign(name("pivot").attr("location"), name("center"));
    b.expr(
        name("col")
            .attr("objects")
            .method("link", vec![pos(name("pivot"))]),
    );

    // Camera: horizontal fov, narrowed on the short axis for portrait frames; fit the bounding sphere.
    b.set(
        "cam_d",
        name("bpy")
            .attr("data")
            .attr("cameras")
            .method("new", vec![pos(s("LD_Cam"))]),
    );
    b.assign(name("cam_d").attr("lens"), float(o.lens));
    b.set(
        "fov",
        int(2).mul(call(
            "math.atan",
            vec![pos(name("cam_d")
                .attr("sensor_width")
                .div(int(2).mul(float(o.lens))))],
        )),
    );
    b.set(
        "aspect",
        name("sc")
            .attr("render")
            .attr("resolution_x")
            .div(name("sc").attr("render").attr("resolution_y")),
    );
    b.set(
        "fov",
        ternary(
            name("aspect").ge(int(1)),
            call(
                "min",
                vec![
                    pos(name("fov")),
                    pos(int(2).mul(call(
                        "math.atan",
                        vec![pos(call("math.tan", vec![pos(name("fov").div(int(2)))])
                            .div(name("aspect")))],
                    ))),
                ],
            ),
            name("fov").mul(name("aspect")),
        ),
    );
    b.set(
        "dist",
        name("radius")
            .div(call("math.sin", vec![pos(name("fov").div(int(2)))]))
            .mul(float(1.1)),
    );
    b.assign(name("cam_d").attr("clip_start"), name("dist").div(int(100)));
    b.assign(name("cam_d").attr("clip_end"), name("dist").mul(int(20)));
    b.set(
        "cam",
        name("bpy")
            .attr("data")
            .attr("objects")
            .method("new", vec![pos(s("LD_Cam")), pos(name("cam_d"))]),
    );
    b.set("el", call("math.radians", vec![pos(float(o.elevation))]));
    b.assign(
        name("cam").attr("location"),
        name("center").add(
            call(
                "Vector",
                vec![pos(tuple(vec![
                    int(0),
                    call("math.cos", vec![pos(name("el"))]).neg(),
                    call("math.sin", vec![pos(name("el"))]),
                ]))],
            )
            .mul(name("dist")),
        ),
    );
    b.assign(
        name("cam").attr("rotation_euler"),
        name("center")
            .sub(name("cam").attr("location"))
            .method("to_track_quat", vec![pos(s("-Z")), pos(s("Y"))])
            .method("to_euler", vec![]),
    );
    b.expr(
        name("col")
            .attr("objects")
            .method("link", vec![pos(name("cam"))]),
    );
    b.assign(name("sc").attr("camera"), name("cam"));
    b.set("_rigged", list(vec![name("cam")]));

    if o.rig.has_studio() {
        b.set("d", name("dist").mul(float(0.8)));
        b.set("key_power", int(60).mul(name("d")).mul(name("d")));
        // (name, azimuth deg, elevation deg, power factor, size factor)
        for (light, az, elv, k, size) in [
            ("Key", -45, 35, 1.0, 1.0),
            ("Fill", 50, 15, 0.35, 1.5),
            ("Rim", 160, 40, 0.8, 0.6),
        ] {
            b.expr(name("_rigged").method(
                "append",
                vec![pos(call(
                    "_area",
                    vec![
                        pos(s(light)),
                        pos(name("key_power").mul(float(k))),
                        pos(name("radius").mul(float(size))),
                        pos(studio_light_loc(az, elv)),
                        pos(name("center")),
                        pos(name("col")),
                    ],
                ))],
            ));
        }
    }

    b.set(
        "world",
        name("sc").attr("world").or(name("bpy")
            .attr("data")
            .attr("worlds")
            .method("new", vec![pos(s("World"))])),
    );
    b.assign(name("sc").attr("world"), name("world"));
    b.set("wt", name("world").attr("node_tree"));
    b.set(
        "bg",
        call("_node", vec![pos(name("wt")), pos(s("BACKGROUND"))]),
    );
    b.set(
        "out_n",
        call("_node", vec![pos(name("wt")), pos(s("OUTPUT_WORLD"))]),
    );

    if o.uses_hdri() {
        let path = o.hdri.as_deref().unwrap_or_default();
        b.set(
            "_envs",
            comp(
                name("n"),
                name("n"),
                name("wt").attr("nodes"),
                Some(name("n").attr("type").eq(s("TEX_ENVIRONMENT"))),
            ),
        );
        b.set(
            "env",
            ternary(name("_envs"), name("_envs").at(int(0)), none()),
        );
        b.if_(name("env").identical_none(), |f| {
            f.assign(
                name("env"),
                name("wt")
                    .attr("nodes")
                    .method("new", vec![pos(s("ShaderNodeTexEnvironment"))]),
            );
        });
        b.assign(
            name("env").attr("image"),
            name("bpy").attr("data").attr("images").method(
                "load",
                vec![
                    pos(name("bpy")
                        .attr("path")
                        .method("abspath", vec![pos(s(path))])),
                    kw("check_existing", boolean(true)),
                ],
            ),
        );
        b.expr(name("wt").attr("links").method(
            "new",
            vec![
                pos(name("env").attr("outputs").at(s("Color"))),
                pos(name("bg").attr("inputs").at(s("Color"))),
            ],
        ));
        b.assign(
            name("bg")
                .attr("inputs")
                .at(s("Strength"))
                .attr("default_value"),
            float(o.hdri_strength),
        );
    } else {
        b.for_(
            name("l"),
            call(
                "list",
                vec![pos(name("bg").attr("inputs").at(s("Color")).attr("links"))],
            ),
            |f| {
                f.expr(
                    name("wt")
                        .attr("links")
                        .method("remove", vec![pos(name("l"))]),
                );
            },
        );
        b.assign(
            name("bg")
                .attr("inputs")
                .at(s("Color"))
                .attr("default_value"),
            tuple(vec![float(0.05), float(0.05), float(0.05), int(1)]),
        );
        let strength = if o.rig == Rig::Hdri { 1.0 } else { 0.5 };
        b.assign(
            name("bg")
                .attr("inputs")
                .at(s("Strength"))
                .attr("default_value"),
            float(strength),
        );
    }
    b.if_(
        name("out_n").not_identical_none().and(
            name("out_n")
                .attr("inputs")
                .at(s("Surface"))
                .attr("is_linked")
                .not(),
        ),
        |f| {
            f.expr(name("wt").attr("links").method(
                "new",
                vec![
                    pos(name("bg").attr("outputs").at(s("Background"))),
                    pos(name("out_n").attr("inputs").at(s("Surface"))),
                ],
            ));
        },
    );

    if o.backdrop {
        b.expr(name("_rigged").method(
            "append",
            vec![pos(call(
                "_backdrop",
                vec![pos(name("lo")), pos(name("hi")), pos(name("col"))],
            ))],
        ));
    }

    // Camera, lights and backdrop orbit together; the asset stays untouched.
    b.expr(
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .method("update", vec![]),
    );
    b.for_(name("ob"), name("_rigged"), |f| {
        f.assign(name("ob").attr("parent"), name("pivot"));
        f.assign(
            name("ob").attr("matrix_parent_inverse"),
            name("pivot")
                .attr("matrix_world")
                .method("inverted", vec![]),
        );
    });

    if o.animated() {
        b.assign(name("sc").attr("frame_start"), int(1));
        b.assign(name("sc").attr("frame_end"), int(o.frames));
        b.assign(
            name("pivot").attr("rotation_euler"),
            tuple(vec![int(0), int(0), int(0)]),
        );
        b.expr(name("pivot").method(
            "keyframe_insert",
            vec![
                pos(s("rotation_euler")),
                kw("index", int(2)),
                kw("frame", int(1)),
            ],
        ));
        // Full turn lands on frame N+1, so frames 1..N loop seamlessly.
        b.assign(
            name("pivot").attr("rotation_euler"),
            tuple(vec![int(0), int(0), int(2).mul(name("math").attr("pi"))]),
        );
        b.expr(name("pivot").method(
            "keyframe_insert",
            vec![
                pos(s("rotation_euler")),
                kw("index", int(2)),
                kw("frame", int(o.frames + 1)),
            ],
        ));
        b.for_(
            name("fc"),
            call("_fcurves", vec![pos(name("pivot"))]),
            |f| {
                f.for_(name("kp"), name("fc").attr("keyframe_points"), |g| {
                    g.assign(name("kp").attr("interpolation"), s("LINEAR"));
                });
            },
        );
    }

    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
            (s("camera"), name("cam").attr("name")),
            (s("lens"), float(o.lens)),
            (
                s("distance"),
                call("round", vec![pos(name("dist")), pos(int(3))]),
            ),
            (s("lights"), int(o.light_count())),
            (s("frames"), int(o.frames)),
            (s("pivot"), name("pivot").attr("name")),
            (s("collection"), name("col").attr("name")),
            (
                s("note"),
                s("frame N+1 == frame 1, so 1..N loops seamlessly"),
            ),
        ]),
    );
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("_out").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("_out"))]));
    b
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    blender::execute(program(o), blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    fn base(rig: Rig) -> Options {
        Options {
            objects: vec!["Hero".into()],
            rig,
            hdri: None,
            hdri_strength: 1.0,
            frames: 120,
            lens: 85.0,
            backdrop: false,
            elevation: 15.0,
            save: None,
        }
    }

    #[test]
    fn studio_rig_adds_three_area_lights_and_loops_the_pivot() {
        let src = render(&program(&base(Rig::Studio)));
        assert!(src.contains("'Key'") && src.contains("'Fill'") && src.contains("'Rim'"));
        assert!(src.contains("keyframe_insert"));
        assert!(src.contains("def _fcurves"));
        assert!(!src.contains("ShaderNodeTexEnvironment"));
    }

    #[test]
    fn hdri_rig_loads_environment_only_when_a_path_is_given() {
        let no_path = render(&program(&base(Rig::Hdri)));
        assert!(!no_path.contains("images.load"));
        assert!(!no_path.contains("'Key'"));
        let with_path = render(&program(&Options {
            hdri: Some("//sky.exr".into()),
            ..base(Rig::Hdri)
        }));
        assert!(with_path.contains("images.load"));
        assert!(with_path.contains("ShaderNodeTexEnvironment"));
    }

    #[test]
    fn single_frame_and_backdrop_are_optional() {
        let still = render(&program(&Options {
            frames: 1,
            ..base(Rig::Studio)
        }));
        assert!(!still.contains("keyframe_insert"));
        assert!(!still.contains("def _fcurves"));
        assert!(!still.contains("'Backdrop'"));
        let stage = render(&program(&Options {
            backdrop: true,
            ..base(Rig::Studio)
        }));
        assert!(stage.contains("'Backdrop'"));
    }
}
