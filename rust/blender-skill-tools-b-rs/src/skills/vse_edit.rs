//! Video Sequencer edit (port of `blender-video-editing/scripts/vse_edit.py`): movies with their
//! audio, image sequences and stills in order, crossfades, a title card, a music bed with a
//! fade-out, rendered to H.264/AAC MP4/MOV/MKV or PNG frames. Builds into its own scene so the
//! user's 3D scenes stay untouched.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, none, pos, s, ternary,
    tuple,
};

/// Movie and image extensions the sequencer accepts (lower-case, as the Python checks them).
const MOVIE: [&str; 7] = [".mp4", ".mov", ".mkv", ".avi", ".webm", ".m4v", ".mxf"];
const IMAGE: [&str; 9] = [
    ".png", ".jpg", ".jpeg", ".exr", ".tif", ".tiff", ".webp", ".bmp", ".tga",
];

#[derive(Debug, Clone)]
pub struct Options {
    pub clips: Vec<String>,
    pub fps: i64,
    pub resolution: (i64, i64),
    pub crossfade: i64,
    pub still_seconds: f64,
    pub title: Option<String>,
    pub title_seconds: f64,
    pub audio: Option<String>,
    pub audio_fade: f64,
    pub out: Option<String>,
    pub render: bool,
    pub scene: String,
    pub save: Option<String>,
}

/// A Python `str` literal, or `None` when absent.
fn opt_str(v: &Option<String>) -> Expr {
    v.as_deref().map_or_else(none, s)
}

fn str_tuple(items: &[&str]) -> Expr {
    tuple(items.iter().map(|x| s(x)).collect())
}

/// `bpy.path.abspath(e)`.
fn abspath(e: Expr) -> Expr {
    name("bpy").attr("path").method("abspath", vec![pos(e)])
}

/// `path.lower().endswith(exts)`, where `exts` is a Python tuple or name.
fn ends_with(path: Expr, exts: Expr) -> Expr {
    path.method("lower", vec![])
        .method("endswith", vec![pos(exts)])
}

/// `_frames(path)`: sorted frame files for a folder or a `#` pattern, else None.
fn def_frames(b: &mut Block) {
    b.def("_frames", &["path"], |d| {
        d.set("p", abspath(name("path")));
        d.if_(call("os.path.isdir", vec![pos(name("p"))]), |f| {
            let images = comp(
                name("f"),
                name("f"),
                call(
                    "glob.glob",
                    vec![pos(call("os.path.join", vec![pos(name("p")), pos(s("*"))]))],
                ),
                Some(ends_with(name("f"), name("IMAGE"))),
            );
            f.set("files", call("sorted", vec![pos(images)]));
            f.ret(name("files").or(none()));
        });
        d.if_(s("#").in_(name("p")), |f| {
            let pattern = call("re.sub", vec![pos(s("#+")), pos(s("*")), pos(name("p"))]);
            f.set(
                "files",
                call("sorted", vec![pos(call("glob.glob", vec![pos(pattern)]))]),
            );
            f.ret(name("files").or(none()));
        });
        d.ret(none());
    });
}

/// `_add_clip(sed, path, channel, start, fps, still_seconds)`: one strip, returns `(strip, sound)`.
fn def_add_clip(b: &mut Block) {
    b.def(
        "_add_clip",
        &["sed", "path", "channel", "start", "fps", "still_seconds"],
        |d| {
            d.set("p", abspath(name("path")));
            let base = call(
                "os.path.basename",
                vec![pos(name("p").method("rstrip", vec![pos(s("/\\"))]))],
            );
            d.set(
                "name",
                call("os.path.splitext", vec![pos(base)])
                    .at(int(0))
                    .or(s("clip")),
            );
            d.set("frames", call("_frames", vec![pos(name("path"))]));
            d.set("sound", none());
            let strips = || name("sed").attr("strips");
            let fit = || kw("fit_method", s("FIT"));
            d.if_else(
                name("frames"),
                |f| {
                    f.set(
                        "st",
                        strips().method(
                            "new_image",
                            vec![
                                pos(name("name")),
                                pos(name("frames").at(int(0))),
                                pos(name("channel")),
                                pos(name("start")),
                                fit(),
                            ],
                        ),
                    );
                    f.for_(name("f"), name("frames").slice(Some(int(1)), None), |g| {
                        g.expr(name("st").attr("elements").method(
                            "append",
                            vec![pos(call("os.path.basename", vec![pos(name("f"))]))],
                        ));
                    });
                },
                |f| {
                    f.if_else(
                        ends_with(name("p"), name("MOVIE")),
                        |g| {
                            g.set(
                                "st",
                                strips().method(
                                    "new_movie",
                                    vec![
                                        pos(name("name")),
                                        pos(name("p")),
                                        pos(name("channel")),
                                        pos(name("start")),
                                        fit(),
                                    ],
                                ),
                            );
                            // A movie's audio is a separate strip; files without audio raise.
                            g.try_exc(
                                "RuntimeError",
                                "_e",
                                |h| {
                                    h.assign(
                                        name("sound"),
                                        strips().method(
                                            "new_sound",
                                            vec![
                                                pos(name("name").add(s("_audio"))),
                                                pos(name("p")),
                                                pos(name("channel").add(int(5))),
                                                pos(name("start")),
                                            ],
                                        ),
                                    );
                                },
                                |h| {
                                    h.assign(name("sound"), none());
                                },
                            );
                        },
                        |g| {
                            g.if_else(
                                ends_with(name("p"), name("IMAGE")),
                                |h| {
                                    h.set(
                                        "st",
                                        strips().method(
                                            "new_image",
                                            vec![
                                                pos(name("name")),
                                                pos(name("p")),
                                                pos(name("channel")),
                                                pos(name("start")),
                                                fit(),
                                            ],
                                        ),
                                    );
                                    let hold = call(
                                        "max",
                                        vec![
                                            pos(int(1)),
                                            pos(call(
                                                "round",
                                                vec![pos(
                                                    name("still_seconds").bin("*", name("fps"))
                                                )],
                                            )),
                                        ],
                                    );
                                    h.assign(
                                        name("st").attr("right_handle"),
                                        name("start").add(hold),
                                    );
                                },
                                |h| {
                                    h.raise(call(
                                        "ValueError",
                                        vec![pos(s("unsupported clip: ")
                                            .add(call("str", vec![pos(name("path"))])))],
                                    ));
                                },
                            );
                        },
                    );
                },
            );
            let first = ternary(name("frames"), name("frames").at(int(0)), name("p"));
            d.if_(call("os.path.exists", vec![pos(first)]).not(), |f| {
                f.raise(call("FileNotFoundError", vec![pos(name("path"))]));
            });
            d.ret(tuple(vec![name("st"), name("sound")]));
        },
    );
}

/// `_output(sc, out)`: H.264/AAC MP4/MOV/MKV, else PNG frames. Returns the absolute path.
fn def_output(b: &mut Block) {
    b.def("_output", &["sc", "out"], |d| {
        d.set("path", abspath(name("out")));
        d.set("st", name("sc").attr("render").attr("image_settings"));
        let video = tuple(vec![s(".mp4"), s(".mov"), s(".mkv")]);
        d.if_else(
            ends_with(name("path"), video),
            |f| {
                // Blender 5.0+: the media type must be set before the file format.
                f.assign(name("st").attr("media_type"), s("VIDEO"));
                f.assign(name("st").attr("file_format"), s("FFMPEG"));
                f.set("ff", name("sc").attr("render").attr("ffmpeg"));
                let mp4 = ends_with(name("path"), s(".mp4"));
                let mov = ends_with(name("path"), s(".mov"));
                f.assign(
                    name("ff").attr("format"),
                    ternary(mp4, s("MPEG4"), ternary(mov, s("QUICKTIME"), s("MKV"))),
                );
                f.assign(
                    tuple(vec![
                        name("ff").attr("codec"),
                        name("ff").attr("constant_rate_factor"),
                        name("ff").attr("ffmpeg_preset"),
                    ]),
                    tuple(vec![s("H264"), s("HIGH"), s("GOOD")]),
                );
                f.assign(
                    tuple(vec![
                        name("ff").attr("audio_codec"),
                        name("ff").attr("audio_bitrate"),
                        name("ff").attr("audio_channels"),
                    ]),
                    tuple(vec![s("AAC"), int(192), s("STEREO")]),
                );
            },
            |f| {
                f.assign(
                    tuple(vec![
                        name("st").attr("media_type"),
                        name("st").attr("file_format"),
                    ]),
                    tuple(vec![s("IMAGE"), s("PNG")]),
                );
            },
        );
        d.assign(name("sc").attr("render").attr("filepath"), name("path"));
        d.ret(name("path"));
    });
}

/// The run body: scene setup, clips with crossfades, title, music, optional render. Mirrors
/// `run()` in vse_edit.py, with the parameters bound as module variables.
fn body(b: &mut Block) {
    let scenes = || name("bpy").attr("data").attr("scenes");
    b.set(
        "sc",
        scenes()
            .method("get", vec![pos(name("scene"))])
            .or(scenes().method("new", vec![pos(name("scene"))])),
    );
    let render = || name("sc").attr("render");
    b.assign(
        tuple(vec![render().attr("fps"), render().attr("fps_base")]),
        tuple(vec![call("int", vec![pos(name("fps"))]), float(1.0)]),
    );
    b.assign(
        tuple(vec![
            render().attr("resolution_x"),
            render().attr("resolution_y"),
        ]),
        name("resolution"),
    );
    b.assign(render().attr("resolution_percentage"), int(100));
    b.assign(render().attr("use_sequencer"), boolean(true));
    // Editorial: footage passes through (AgX would grade it).
    b.assign(
        name("sc").attr("view_settings").attr("view_transform"),
        s("Standard"),
    );
    b.assign(name("sc").attr("view_settings").attr("look"), s("None"));
    b.set("sed", name("sc").method("sequence_editor_create", vec![]));
    // Removing a clip also removes its crossfade.
    b.for_(
        name("nm"),
        comp(
            name("s").attr("name"),
            name("s"),
            name("sed").attr("strips"),
            None,
        ),
        |f| {
            f.if_(name("nm").in_(name("sed").attr("strips")), |g| {
                g.expr(name("sed").attr("strips").method(
                    "remove",
                    vec![pos(name("sed").attr("strips").at(name("nm")))],
                ));
            });
        },
    );
    b.assign(
        tuple(vec![name("placed"), name("start"), name("prev")]),
        tuple(vec![list(vec![]), int(1), none()]),
    );
    b.for_(
        tuple(vec![name("i"), name("c")]),
        call("enumerate", vec![pos(name("clips"))]),
        |f| {
            f.set("ch", int(1).add(name("i").bin("%", int(2))));
            f.assign(
                tuple(vec![name("st"), name("snd")]),
                call(
                    "_add_clip",
                    vec![
                        pos(name("sed")),
                        pos(name("c")),
                        pos(name("ch")),
                        pos(name("start")),
                        pos(name("fps")),
                        pos(name("still_seconds")),
                    ],
                ),
            );
            f.set(
                "info",
                dict(vec![
                    (s("name"), name("st").attr("name")),
                    (s("start"), name("st").attr("left_handle")),
                    (s("end"), name("st").attr("right_handle")),
                ]),
            );
            f.if_(
                name("prev")
                    .not_identical_none()
                    .and(name("crossfade").gt(int(0))),
                |g| {
                    let prev_len = name("prev")
                        .attr("right_handle")
                        .sub(name("prev").attr("left_handle"))
                        .sub(int(1));
                    let st_len = name("st")
                        .attr("right_handle")
                        .sub(name("st").attr("left_handle"))
                        .sub(int(1));
                    g.set(
                        "xf",
                        call(
                            "min",
                            vec![pos(name("crossfade")), pos(prev_len), pos(st_len)],
                        ),
                    );
                    g.if_(name("xf").gt(int(0)), |h| {
                        // Slide the new clip back to overlap, then fade across the overlap.
                        h.set(
                            "shift",
                            name("prev")
                                .attr("right_handle")
                                .sub(name("xf"))
                                .sub(name("st").attr("left_handle")),
                        );
                        h.aug(name("st").attr("frame_start"), "+", name("shift"));
                        h.if_(name("snd"), |k| {
                            k.aug(name("snd").attr("frame_start"), "+", name("shift"));
                        });
                        h.expr(name("sed").attr("strips").method(
                            "new_effect",
                            vec![
                                pos(s("XF_").add(call("str", vec![pos(name("i"))]))),
                                pos(s("CROSS")),
                                pos(int(3)),
                                pos(name("st").attr("left_handle")),
                                kw("length", name("xf")),
                                kw("input1", name("prev")),
                                kw("input2", name("st")),
                            ],
                        ));
                        h.expr(name("info").method(
                            "update",
                            vec![
                                kw("start", name("st").attr("left_handle")),
                                kw("end", name("st").attr("right_handle")),
                                kw("crossfade", name("xf")),
                            ],
                        ));
                    });
                },
            );
            f.expr(name("placed").method("append", vec![pos(name("info"))]));
            f.assign(
                tuple(vec![name("prev"), name("start")]),
                tuple(vec![name("st"), name("st").attr("right_handle")]),
            );
        },
    );
    let end_of = comp(
        name("s").attr("right_handle"),
        name("s"),
        name("sed").attr("strips"),
        None,
    );
    b.set("end", call("max", vec![pos(end_of)]).sub(int(1)));
    b.assign(
        tuple(vec![
            name("sc").attr("frame_start"),
            name("sc").attr("frame_end"),
        ]),
        tuple(vec![int(1), name("end")]),
    );
    b.if_(name("title"), |f| {
        f.set(
            "t",
            name("sed").attr("strips").method(
                "new_effect",
                vec![
                    pos(s("Title")),
                    pos(s("TEXT")),
                    pos(int(4)),
                    pos(int(1)),
                    kw(
                        "length",
                        call(
                            "max",
                            vec![
                                pos(int(1)),
                                pos(call(
                                    "round",
                                    vec![pos(name("title_seconds").bin("*", name("fps")))],
                                )),
                            ],
                        ),
                    ),
                ],
            ),
        );
        f.assign(
            tuple(vec![name("t").attr("text"), name("t").attr("font_size")]),
            tuple(vec![
                name("title"),
                call(
                    "max",
                    vec![
                        pos(int(24)),
                        pos(name("resolution").at(int(1)).bin("*", float(0.07))),
                    ],
                ),
            ]),
        );
        // Lower third.
        f.assign(
            tuple(vec![
                name("t").attr("location"),
                name("t").attr("alignment_x"),
                name("t").attr("anchor_x"),
            ]),
            tuple(vec![
                tuple(vec![float(0.5), float(0.15)]),
                s("CENTER"),
                s("CENTER"),
            ]),
        );
        f.assign(name("t").attr("use_shadow"), boolean(true));
        f.assign(name("t").attr("blend_type"), s("ALPHA_OVER"));
    });
    b.if_(name("audio"), |f| {
        f.set(
            "a",
            name("sed").attr("strips").method(
                "new_sound",
                vec![
                    pos(s("Music")),
                    pos(abspath(name("audio"))),
                    pos(int(8)),
                    pos(int(1)),
                ],
            ),
        );
        f.if_(
            name("a").attr("right_handle").gt(name("end").add(int(1))),
            |g| {
                g.assign(name("a").attr("right_handle"), name("end").add(int(1)));
            },
        );
        f.set(
            "fade",
            call(
                "max",
                vec![
                    pos(int(1)),
                    pos(call(
                        "round",
                        vec![pos(name("audio_fade").bin("*", name("fps")))],
                    )),
                ],
            ),
        );
        f.assign(name("a").attr("volume"), float(1.0));
        f.expr(name("a").method(
            "keyframe_insert",
            vec![
                pos(s("volume")),
                kw(
                    "frame",
                    call("max", vec![pos(int(1)), pos(name("end").sub(name("fade")))]),
                ),
            ],
        ));
        f.assign(name("a").attr("volume"), float(0.0));
        f.expr(name("a").method(
            "keyframe_insert",
            vec![pos(s("volume")), kw("frame", name("end"))],
        ));
        f.assign(name("a").attr("volume"), float(1.0));
    });
    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
            (s("scene"), name("sc").attr("name")),
            (s("clips"), name("placed")),
            (s("frame_end"), name("end")),
            (s("fps"), call("int", vec![pos(name("fps"))])),
            (
                s("duration_s"),
                call(
                    "round",
                    vec![pos(name("end").div(name("fps"))), pos(int(3))],
                ),
            ),
            (
                s("strips"),
                call("len", vec![pos(name("sed").attr("strips"))]),
            ),
        ]),
    );
    b.set(
        "ws",
        call(
            "getattr",
            vec![
                pos(name("bpy").attr("context")),
                pos(s("workspace")),
                pos(none()),
            ],
        ),
    );
    b.if_(
        name("ws").not_identical_none().and(call(
            "hasattr",
            vec![pos(name("ws")), pos(s("sequencer_scene"))],
        )),
        |f| {
            // Blender 5.0+: the VSE shows the workspace's sequencer scene.
            f.assign(name("ws").attr("sequencer_scene"), name("sc"));
        },
    );
    b.if_(name("out"), |f| {
        f.set(
            "path",
            call("_output", vec![pos(name("sc")), pos(name("out"))]),
        );
        f.assign(name("_out").at(s("out")), name("path"));
        f.if_(name("render"), |g| {
            g.with_(
                name("bpy")
                    .attr("context")
                    .method("temp_override", vec![kw("scene", name("sc"))]),
                None,
                |h| {
                    h.expr(name("bpy").attr("ops").attr("render").method(
                        "render",
                        vec![
                            kw("animation", boolean(true)),
                            kw("scene", name("sc").attr("name")),
                        ],
                    ));
                },
            );
            g.if_(
                name("sc")
                    .attr("render")
                    .attr("image_settings")
                    .attr("media_type")
                    .eq(s("VIDEO")),
                |h| {
                    h.assign(
                        name("_out").at(s("bytes")),
                        ternary(
                            call("os.path.exists", vec![pos(name("path"))]),
                            call("os.path.getsize", vec![pos(name("path"))]),
                            int(0),
                        ),
                    );
                },
            );
        });
    });
}

pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    b.import("glob");
    b.import("os");
    b.import("re");
    b.set("MOVIE", str_tuple(&MOVIE));
    b.set("IMAGE", str_tuple(&IMAGE));
    def_frames(&mut b);
    def_add_clip(&mut b);
    def_output(&mut b);
    b.set("clips", list(o.clips.iter().map(|c| s(c)).collect()));
    b.set("fps", int(o.fps));
    b.set(
        "resolution",
        tuple(vec![int(o.resolution.0), int(o.resolution.1)]),
    );
    b.set("crossfade", int(o.crossfade));
    b.set("still_seconds", float(o.still_seconds));
    b.set("title", opt_str(&o.title));
    b.set("title_seconds", float(o.title_seconds));
    b.set("audio", opt_str(&o.audio));
    b.set("audio_fade", float(o.audio_fade));
    b.set("out", opt_str(&o.out));
    b.set("render", boolean(o.render));
    b.set("scene", s(&o.scene));
    body(&mut b);
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("_out").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("_out"))]));
    b
}

fn check(o: &Options) -> Result<()> {
    if o.clips.is_empty() {
        bail!("--clips is required");
    }
    Ok(())
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    check(o)?;
    blender::execute(program(o), blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;
    use anyhow::Context as _;

    fn base() -> Options {
        Options {
            clips: vec!["//renders/sh010/".into(), "//logo.png".into()],
            fps: 30,
            resolution: (1920, 1080),
            crossfade: 12,
            still_seconds: 3.0,
            title: None,
            title_seconds: 3.0,
            audio: None,
            audio_fade: 1.0,
            out: None,
            render: false,
            scene: "Edit".into(),
            save: None,
        }
    }

    #[test]
    fn crossfade_is_a_cross_effect_on_channel_three() {
        let src = render(&program(&base()));
        assert!(src.contains("'CROSS'"));
        assert!(src.contains("'XF_'"));
        assert!(src.contains("ch = (1 + (i % 2))"));
    }

    #[test]
    fn video_output_sets_media_type_before_file_format() -> anyhow::Result<()> {
        let src = render(&program(&base()));
        let media = src
            .find("st.media_type = 'VIDEO'")
            .context("video media type")?;
        let format = src
            .find("st.file_format = 'FFMPEG'")
            .context("ffmpeg format")?;
        assert!(media < format, "Blender 5.0 needs media_type first");
        assert!(src.contains("'H264'") && src.contains("'AAC'"));
        Ok(())
    }

    #[test]
    fn render_runs_in_the_edit_scene_only() {
        let mut o = base();
        o.out = Some("//edit.mp4".into());
        o.render = true;
        let src = render(&program(&o));
        assert!(src.contains("bpy.context.temp_override(scene=sc)"));
        assert!(src.contains("bpy.ops.render.render(animation=True, scene=sc.name)"));
    }

    #[test]
    fn music_fades_out_with_keyframes() {
        let mut o = base();
        o.audio = Some("//music.wav".into());
        let src = render(&program(&o));
        assert!(src.contains("keyframe_insert('volume', frame=max(1, (end - fade)))"));
        assert!(src.contains("keyframe_insert('volume', frame=end)"));
    }

    #[test]
    fn save_happens_before_the_result_is_emitted() -> anyhow::Result<()> {
        let mut o = base();
        o.save = Some("//edit.blend".into());
        let src = render(&program(&o));
        let save = src.find("save_as_mainfile").context("save")?;
        let emit = src.rfind("_emit(_out)").context("emit")?;
        assert!(save < emit);
        assert!(src.contains("_out['saved'] = '//edit.blend'"));
        Ok(())
    }
}
