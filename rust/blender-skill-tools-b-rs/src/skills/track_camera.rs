//! Automatic camera solve from footage (port of `blender-video-editing/scripts/track_camera.py`):
//! detect and track features at the start and end of the shot, drop short tracks, solve, drop
//! high-error tracks, re-solve, then set up the 3D scene. Motion-tracking operators need a Clip
//! Editor, so the program only runs in a live Blender session with a window (blender-mcp or the
//! UI). `--print-program` emits it for that route; a background run reports an error.

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::py::{
    Arg, Block, Expr, Stmt, boolean, call, comp, dict, float, int, kw, lambda, list, name, none,
    pos, s, ternary, tuple,
};

#[derive(Debug, Clone)]
pub struct Options {
    /// Footage path; `//` is relative to the open .blend.
    pub clip: String,
    /// Focal length in mm; default: refined by the solver.
    pub focal: Option<f64>,
    /// Sensor width in mm.
    pub sensor: Option<f64>,
    pub threshold: f64,
    pub min_distance: i64,
    pub min_frames: i64,
    pub max_error: f64,
    /// Nodal pans: rotation-only solve.
    pub tripod: bool,
    pub setup_scene: bool,
}

fn check(o: &Options) -> Result<()> {
    if o.clip.is_empty() {
        bail!("clip is required");
    }
    for (label, v) in [("focal", o.focal), ("sensor", o.sensor)] {
        if let Some(v) = v
            && (v.is_nan() || v <= 0.0)
        {
            bail!("{label} must be positive, got {v}");
        }
    }
    Ok(())
}

/// `bpy.context.temp_override(**ctx)`.
fn override_ctx() -> Expr {
    name("bpy")
        .attr("context")
        .method("temp_override", vec![crate::py::dstar(name("ctx"))])
}

/// `bpy.ops.clip.<op>(<args>)` as a statement.
fn clip_op(op: &str, args: Vec<Arg>) -> Stmt {
    Stmt::Expr(name("bpy").attr("ops").attr("clip").method(op, args))
}

/// `RuntimeError(<msg>)`.
fn runtime_error(msg: &str) -> Expr {
    call("RuntimeError", vec![pos(s(msg))])
}

/// `tr.objects.active.tracks`.
fn active_tracks() -> Expr {
    name("tr").attr("objects").attr("active").attr("tracks")
}

/// `(ok, err) = _solve(ctx, mc)`.
fn solve_into_ok_err() -> (Expr, Expr) {
    (
        tuple(vec![name("ok"), name("err")]),
        call("_solve", vec![pos(name("ctx")), pos(name("mc"))]),
    )
}

/// `_clip_area()`: the window and its largest area, to borrow as a Clip Editor.
fn def_clip_area(b: &mut Block) {
    b.def("_clip_area", &[], |d| {
        let windows = name("bpy")
            .attr("context")
            .attr("window_manager")
            .attr("windows");
        d.set(
            "win",
            name("bpy").attr("context").attr("window").or(ternary(
                windows.clone(),
                windows.at(int(0)),
                none(),
            )),
        );
        d.if_(name("win").identical_none(), |g| {
            g.raise(runtime_error(
                "motion tracking needs a window: run in a live session (blender-mcp/UI), not -b",
            ));
        });
        d.set(
            "area",
            call(
                "max",
                vec![
                    pos(name("win").attr("screen").attr("areas")),
                    kw(
                        "key",
                        lambda(
                            &["a"],
                            name("a").attr("width").mul(name("a").attr("height")),
                        ),
                    ),
                ],
            ),
        );
        d.ret(tuple(vec![name("win"), name("area")]));
    });
}

/// `_solve(ctx, clip)`: runs the solver in the Clip Editor context; returns (valid, average error).
fn def_solve(b: &mut Block) {
    b.def("_solve", &["ctx", "clip"], |d| {
        d.with_(override_ctx(), None, |g| {
            g.expr(
                name("bpy")
                    .attr("ops")
                    .attr("clip")
                    .method("solve_camera", vec![]),
            );
        });
        d.set(
            "rec",
            name("clip")
                .attr("tracking")
                .attr("objects")
                .attr("active")
                .attr("reconstruction"),
        );
        d.ret(tuple(vec![
            name("rec").attr("is_valid"),
            name("rec").attr("average_error"),
        ]));
    });
}

/// Live program: configure the clip and solver, track from both ends, solve, prune, re-solve,
/// set up the scene, and emit the result. The Clip Editor area is restored in a `finally`.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    def_clip_area(&mut b);
    def_solve(&mut b);
    b.if_(name("bpy").attr("app").attr("background"), |g| {
        g.raise(runtime_error(
            "motion tracking operators need a Clip Editor: run in a live session (blender-mcp)",
        ));
    });
    b.set(
        "mc",
        name("bpy").attr("data").attr("movieclips").method(
            "load",
            vec![
                pos(name("bpy")
                    .attr("path")
                    .method("abspath", vec![pos(s(&o.clip))])),
                kw("check_existing", boolean(true)),
            ],
        ),
    );
    b.set("sc", name("bpy").attr("context").attr("scene"));
    b.assign(name("sc").attr("active_clip"), name("mc"));
    b.set("tr", name("mc").attr("tracking"));
    // Sensor first: focal is stored in pixels, so a later sensor change rescales the mm value.
    if let Some(sensor) = o.sensor {
        b.assign(
            name("tr").attr("camera").attr("sensor_width"),
            float(sensor),
        );
    }
    if let Some(focal) = o.focal {
        b.assign(name("tr").attr("camera").attr("focal_length"), float(focal));
    }
    b.set("st", name("tr").attr("settings"));
    b.assign(name("st").attr("default_pattern_size"), int(21));
    b.assign(name("st").attr("default_search_size"), int(71));
    b.assign(name("st").attr("default_motion_model"), s("Loc"));
    b.assign(name("st").attr("use_default_brute"), boolean(true));
    b.assign(name("st").attr("use_default_normalization"), boolean(true));
    b.assign(name("st").attr("default_correlation_min"), float(0.75));
    b.assign(
        name("st").attr("use_keyframe_selection"),
        boolean(!o.tripod),
    );
    b.assign(name("st").attr("use_tripod_solver"), boolean(o.tripod));
    b.assign(
        name("st").attr("refine_intrinsics_focal_length"),
        boolean(o.focal.is_none()),
    );
    b.set("first", name("mc").attr("frame_start"));
    b.set(
        "last",
        name("mc")
            .attr("frame_start")
            .add(name("mc").attr("frame_duration"))
            .sub(int(1)),
    );
    b.assign(
        tuple(vec![name("win"), name("area")]),
        call("_clip_area", vec![]),
    );
    b.set("old", name("area").attr("ui_type"));
    b.assign(name("area").attr("ui_type"), s("CLIP_EDITOR"));
    b.try_finally(
        |t| {
            t.set("space", name("area").attr("spaces").attr("active"));
            t.assign(name("space").attr("clip"), name("mc"));
            t.assign(name("space").attr("mode"), s("TRACKING"));
            t.set(
                "region",
                comp(
                    name("r"),
                    name("r"),
                    name("area").attr("regions"),
                    Some(name("r").attr("type").eq(s("WINDOW"))),
                )
                .at(int(0)),
            );
            t.set(
                "ctx",
                call(
                    "dict",
                    vec![
                        kw("window", name("win")),
                        kw("screen", name("win").attr("screen")),
                        kw("area", name("area")),
                        kw("region", name("region")),
                        kw("space_data", name("space")),
                        kw("edit_movieclip", name("mc")),
                    ],
                ),
            );
            t.with_(override_ctx(), None, |g| {
                // Features entering late in the shot are tracked too, so both ends are seeded.
                g.for_(
                    tuple(vec![name("frame"), name("backwards")]),
                    tuple(vec![
                        tuple(vec![name("first"), boolean(false)]),
                        tuple(vec![name("last"), boolean(true)]),
                    ]),
                    |f| {
                        f.expr(name("sc").method("frame_set", vec![pos(name("frame"))]));
                        f.push(clip_op("select_all", vec![kw("action", s("DESELECT"))]));
                        f.push(clip_op(
                            "detect_features",
                            vec![
                                kw("threshold", float(o.threshold)),
                                kw("min_distance", int(o.min_distance)),
                                kw("margin", int(16)),
                            ],
                        ));
                        f.push(clip_op(
                            "track_markers",
                            vec![kw("backwards", name("backwards")), kw("sequence", boolean(true))],
                        ));
                    },
                );
                g.push(clip_op("select_all", vec![kw("action", s("SELECT"))]));
                g.push(clip_op(
                    "clean_tracks",
                    vec![
                        kw("frames", int(o.min_frames)),
                        kw("error", float(0.0)),
                        kw("action", s("DELETE_TRACK")),
                    ],
                ));
            });
            let (ok_err, solve) = solve_into_ok_err();
            t.assign(ok_err, solve);
            t.set("removed", int(0));
            t.if_(name("ok").and(name("err").gt(float(o.max_error * 0.5))), |g| {
                // Second pass without the worst tracks.
                g.set("n0", call("len", vec![pos(active_tracks())]));
                g.with_(override_ctx(), None, |w| {
                    w.push(clip_op("select_all", vec![kw("action", s("SELECT"))]));
                    w.push(clip_op(
                        "clean_tracks",
                        vec![
                            kw("frames", int(0)),
                            kw("error", float(o.max_error)),
                            kw("action", s("DELETE_TRACK")),
                        ],
                    ));
                });
                g.set("removed", name("n0").sub(call("len", vec![pos(active_tracks())])));
                let (ok_err, solve) = solve_into_ok_err();
                g.assign(ok_err, solve);
            });
            t.set(
                "_out",
                dict(vec![
                    (s("ok"), boolean(true)),
                    (s("clip"), name("mc").attr("name")),
                    (s("frames"), list(vec![name("first"), name("last")])),
                    (s("solved"), name("ok")),
                    (s("solve_error_px"), call("round", vec![pos(name("err")), pos(int(4))])),
                    (s("tracks"), call("len", vec![pos(active_tracks())])),
                    (s("removed_high_error"), name("removed")),
                    (
                        s("bundles"),
                        call(
                            "sum",
                            vec![pos(comp(
                                int(1),
                                name("t"),
                                active_tracks(),
                                Some(name("t").attr("has_bundle")),
                            ))],
                        ),
                    ),
                    (
                        s("focal_mm"),
                        call(
                            "round",
                            vec![pos(name("tr").attr("camera").attr("focal_length")), pos(int(3))],
                        ),
                    ),
                    (s("tripod"), boolean(o.tripod)),
                ]),
            );
            if o.setup_scene {
                t.if_(name("ok"), |g| {
                    g.assign(name("sc").attr("frame_start"), name("first"));
                    g.assign(name("sc").attr("frame_end"), name("last"));
                    g.with_(override_ctx(), None, |w| {
                        w.push(clip_op("setup_tracking_scene", vec![]));
                    });
                    g.assign(
                        name("_out").at(s("camera")),
                        ternary(
                            name("sc").attr("camera"),
                            name("sc").attr("camera").attr("name"),
                            none(),
                        ),
                    );
                });
            }
            t.if_else(
                name("ok").not(),
                |g| {
                    g.assign(
                        name("_out").at(s("warning")),
                        s("solve failed: give --focal/--sensor, track more frames, or use tripod=True for pans"),
                    );
                },
                |g| {
                    g.if_(name("err").gt(float(1.0)), |w| {
                        w.assign(
                            name("_out").at(s("warning")),
                            s("solve error ")
                                .add(call("format", vec![pos(name("err")), pos(s(".2f"))]))
                                .add(s(" px: > 0.5 px will slide; refine tracks around the keyframes")),
                        );
                    });
                },
            );
        },
        |f| {
            f.assign(name("area").attr("ui_type"), name("old"));
        },
    );
    b.expr(call("_emit", vec![pos(name("_out"))]));
    b
}

/// Live-session source for `--print-program`: the program without `sys.exit`, so a failed call
/// reports through the result line and Blender keeps running.
pub fn live_source(o: &Options) -> Result<String> {
    check(o)?;
    Ok(blender::live_source(program(o)))
}

/// `track-camera` without `--print-program`: the Clip Editor needs a live window, so a
/// background run always fails.
pub fn run(o: &Options) -> Result<Value> {
    check(o)?;
    bail!(
        "motion tracking operators need a Clip Editor: run in a live session (blender-mcp); use --print-program"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Options {
        Options {
            clip: "C:/shots/sh010.mp4".to_owned(),
            focal: Some(35.0),
            sensor: Some(36.0),
            threshold: 0.3,
            min_distance: 60,
            min_frames: 10,
            max_error: 2.0,
            tripod: false,
            setup_scene: true,
        }
    }

    #[test]
    fn live_program_solves_and_never_exits_the_session() -> anyhow::Result<()> {
        let src = live_source(&base())?;
        assert!(src.contains("bpy.ops.clip.solve_camera()"));
        assert!(src.contains("bpy.ops.clip.setup_tracking_scene()"));
        assert!(!src.contains("sys.exit"));
        assert!(src.contains("'C:/shots/sh010.mp4'"));
        Ok(())
    }

    #[test]
    fn focal_unset_lets_the_solver_refine_intrinsics() -> anyhow::Result<()> {
        let mut o = base();
        o.focal = None;
        o.sensor = None;
        let src = live_source(&o)?;
        assert!(src.contains("refine_intrinsics_focal_length = True"));
        assert!(!src.contains("tr.camera.focal_length = "));
        Ok(())
    }

    #[test]
    fn tripod_switches_to_rotation_only_solve() -> anyhow::Result<()> {
        let mut o = base();
        o.tripod = true;
        let src = live_source(&o)?;
        assert!(src.contains("use_tripod_solver = True"));
        assert!(src.contains("use_keyframe_selection = False"));
        Ok(())
    }

    #[test]
    fn setup_scene_flag_controls_the_scene_setup_call() -> anyhow::Result<()> {
        let mut o = base();
        o.setup_scene = false;
        let src = live_source(&o)?;
        assert!(!src.contains("setup_tracking_scene"));
        Ok(())
    }

    #[test]
    fn non_positive_focal_and_empty_clip_are_rejected() {
        let mut o = base();
        o.focal = Some(0.0);
        assert!(live_source(&o).is_err());
        let mut o = base();
        o.clip.clear();
        assert!(live_source(&o).is_err());
    }

    #[test]
    fn background_run_fails_without_a_clip_editor() {
        assert!(run(&base()).is_err());
    }
}
