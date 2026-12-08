//! Port of `blender-rendering/scripts/render_batch.py`: still or animation renders with quality
//! presets, GPU selection, per-camera batches and any output format. Native code validates the
//! frame spec and picks the format branch; Blender receives the render settings and the frame loop.

use std::path::Path;

use anyhow::{Result, bail};
use clap::ValueEnum;
use serde_json::Value;

use crate::blender;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, list, name, pos, s, ternary, tuple,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Preset {
    Preview,
    Final,
    Product,
}

/// Quality knobs of one preset.
struct Tuning {
    cycles_samples: i64,
    cycles_threshold: f64,
    eevee_samples: i64,
    eevee_raytracing: bool,
    percent: i64,
    transparent: bool,
}

impl Preset {
    fn tuning(self) -> Tuning {
        match self {
            Preset::Preview => Tuning {
                cycles_samples: 64,
                cycles_threshold: 0.05,
                eevee_samples: 16,
                eevee_raytracing: false,
                percent: 50,
                transparent: false,
            },
            Preset::Final => Tuning {
                cycles_samples: 512,
                cycles_threshold: 0.01,
                eevee_samples: 128,
                eevee_raytracing: true,
                percent: 100,
                transparent: false,
            },
            Preset::Product => Tuning {
                cycles_samples: 1024,
                cycles_threshold: 0.005,
                eevee_samples: 256,
                eevee_raytracing: true,
                percent: 100,
                transparent: true,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    #[value(name = "PNG")]
    Png,
    #[value(name = "JPEG")]
    Jpeg,
    #[value(name = "EXR")]
    Exr,
    #[value(name = "EXR_MULTI")]
    ExrMulti,
    #[value(name = "MP4")]
    Mp4,
    #[value(name = "WEBM")]
    Webm,
}

impl Format {
    /// (`image_settings.media_type`, `image_settings.file_format`, file extension)
    fn spec(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Format::Png => ("IMAGE", "PNG", ".png"),
            Format::Jpeg => ("IMAGE", "JPEG", ".jpg"),
            Format::Exr => ("IMAGE", "OPEN_EXR", ".exr"),
            Format::ExrMulti => ("MULTI_LAYER_IMAGE", "OPEN_EXR_MULTILAYER", ".exr"),
            Format::Mp4 => ("VIDEO", "FFMPEG", ".mp4"),
            Format::Webm => ("VIDEO", "FFMPEG", ".webm"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Device {
    #[value(name = "GPU")]
    Gpu,
    #[value(name = "CPU")]
    Cpu,
}

impl Device {
    fn label(self) -> &'static str {
        match self {
            Device::Gpu => "GPU",
            Device::Cpu => "CPU",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Render engine id (`CYCLES`, `BLENDER_EEVEE`, `BLENDER_WORKBENCH`); default: scene's engine.
    pub engine: Option<String>,
    pub preset: Preset,
    /// Resolution as (x, y).
    pub res: Option<(i64, i64)>,
    pub percent: Option<i64>,
    pub samples: Option<i64>,
    /// Output path; `####` is replaced by the frame number. `//` is blend-relative.
    pub out: String,
    pub format: Format,
    /// Frame spec such as `1-120` or `1,12,24`; default: the current frame.
    pub frames: Option<String>,
    /// Camera object names; default: the scene camera.
    pub cameras: Vec<String>,
    /// View transform (`AgX`, `Khronos PBR Neutral`, `Standard`, ...).
    pub view: Option<String>,
    /// Look name, e.g. `AgX - Punchy`.
    pub look: Option<String>,
    /// Force film transparency; default follows the preset.
    pub transparent: Option<bool>,
    pub device: Device,
}

/// Expands a frame spec (`1-3,7`) into frame numbers, as the script's `_frames` does.
pub fn parse_frames(spec: &str) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        match part.split_once('-') {
            Some((a, b)) => out.extend(a.trim().parse::<i64>()?..=b.trim().parse::<i64>()?),
            None => out.push(part.trim().parse()?),
        }
    }
    if out.is_empty() {
        bail!("--frames `{spec}` selects no frames");
    }
    Ok(out)
}

/// First GPU backend (OptiX > CUDA > HIP > Metal > oneAPI) exposing a non-CPU device, else CPU.
fn def_gpu(b: &mut Block) {
    b.def("_gpu", &["sc", "device"], |d| {
        d.if_(name("device").eq(s("CPU")), |t| {
            t.assign(name("sc").attr("cycles").attr("device"), s("CPU"));
            t.ret(s("CPU"));
        });
        d.set(
            "prefs",
            name("bpy")
                .attr("context")
                .attr("preferences")
                .attr("addons")
                .at(s("cycles"))
                .attr("preferences"),
        );
        d.for_(
            name("backend"),
            tuple(
                ["OPTIX", "CUDA", "HIP", "METAL", "ONEAPI"]
                    .iter()
                    .map(|t| s(t))
                    .collect(),
            ),
            |f| {
                f.try_exc(
                    "TypeError",
                    "_e",
                    |t| {
                        t.assign(name("prefs").attr("compute_device_type"), name("backend"));
                    },
                    |h| {
                        h.cont();
                    },
                );
                f.expr(name("prefs").method("refresh_devices", vec![]));
                f.if_(
                    call(
                        "any",
                        vec![pos(comp(
                            name("d").attr("type").ne(s("CPU")),
                            name("d"),
                            name("prefs").attr("devices"),
                            None,
                        ))],
                    ),
                    |t| {
                        t.for_(name("d"), name("prefs").attr("devices"), |g| {
                            g.assign(name("d").attr("use"), name("d").attr("type").ne(s("CPU")));
                        });
                        t.assign(name("sc").attr("cycles").attr("device"), s("GPU"));
                        t.ret(name("backend"));
                    },
                );
            },
        );
        d.assign(name("sc").attr("cycles").attr("device"), s("CPU"));
        d.ret(s("CPU"));
    });
}

/// Frame list expression: literal numbers from the spec, or the current frame when unset.
fn frames_expr(frames: &Option<Vec<i64>>) -> Expr {
    match frames {
        Some(v) => list(v.iter().map(|f| int(*f)).collect()),
        None => list(vec![name("sc").attr("frame_current")]),
    }
}

pub fn program(o: &Options) -> Result<Block> {
    let frames = o.frames.as_deref().map(parse_frames).transpose()?;
    let tune = o.preset.tuning();
    let (media, fmt, ext) = o.format.spec();
    let video = media == "VIDEO";
    let exr = fmt == "OPEN_EXR" || fmt == "OPEN_EXR_MULTILAYER";

    let mut b = Block::new();
    b.import("os");
    b.import("time");
    def_gpu(&mut b);
    b.set("sc", name("bpy").attr("context").attr("scene"));
    b.set("r", name("sc").attr("render"));
    if let Some(engine) = &o.engine {
        b.assign(name("r").attr("engine"), s(engine));
    }
    b.set("info", dict(vec![(s("engine"), name("r").attr("engine"))]));

    b.if_(name("r").attr("engine").eq(s("CYCLES")), |c| {
        c.assign(
            name("info").at(s("device")),
            call("_gpu", vec![pos(name("sc")), pos(s(o.device.label()))]),
        );
        c.assign(
            name("sc").attr("cycles").attr("samples"),
            int(tune.cycles_samples),
        );
        c.assign(
            name("sc").attr("cycles").attr("adaptive_threshold"),
            float(tune.cycles_threshold),
        );
        c.assign(
            name("sc").attr("cycles").attr("use_denoising"),
            boolean(true),
        );
        c.assign(
            name("sc").attr("cycles").attr("use_adaptive_sampling"),
            boolean(true),
        );
        if let Some(n) = o.samples {
            c.assign(name("sc").attr("cycles").attr("samples"), int(n));
        }
        c.assign(
            name("sc").attr("cycles").attr("denoiser"),
            ternary(
                name("info").at(s("device")).eq(s("OPTIX")),
                s("OPTIX"),
                s("OPENIMAGEDENOISE"),
            ),
        );
    });
    b.if_(name("r").attr("engine").eq(s("BLENDER_EEVEE")), |e| {
        e.assign(
            name("sc").attr("eevee").attr("taa_render_samples"),
            int(tune.eevee_samples),
        );
        e.assign(
            name("sc").attr("eevee").attr("use_raytracing"),
            boolean(tune.eevee_raytracing),
        );
        if let Some(n) = o.samples {
            e.assign(name("sc").attr("eevee").attr("taa_render_samples"), int(n));
        }
    });

    if let Some((x, y)) = o.res {
        b.assign(
            tuple(vec![
                name("r").attr("resolution_x"),
                name("r").attr("resolution_y"),
            ]),
            tuple(vec![int(x), int(y)]),
        );
    }
    b.assign(
        name("r").attr("resolution_percentage"),
        int(o.percent.unwrap_or(tune.percent)),
    );
    b.assign(
        name("r").attr("film_transparent"),
        boolean(o.transparent.unwrap_or(tune.transparent)),
    );
    if let Some(view) = &o.view {
        b.assign(
            name("sc").attr("view_settings").attr("view_transform"),
            s(view),
        );
    }
    if let Some(look) = &o.look {
        b.assign(name("sc").attr("view_settings").attr("look"), s(look));
    }

    // 5.0+: media_type must be set before file_format.
    b.set("img", name("r").attr("image_settings"));
    b.assign(name("img").attr("media_type"), s(media));
    b.assign(name("img").attr("file_format"), s(fmt));
    if exr {
        b.assign(name("img").attr("color_depth"), s("16"));
        b.assign(name("img").attr("exr_codec"), s("DWAA"));
    } else if fmt == "PNG" {
        b.assign(
            name("img").attr("color_mode"),
            ternary(name("r").attr("film_transparent"), s("RGBA"), s("RGB")),
        );
    }
    if video {
        let mp4 = o.format == Format::Mp4;
        b.assign(
            name("r").attr("ffmpeg").attr("format"),
            s(if mp4 { "MPEG4" } else { "WEBM" }),
        );
        b.assign(
            name("r").attr("ffmpeg").attr("codec"),
            s(if mp4 { "H264" } else { "AV1" }),
        );
        b.assign(
            name("r").attr("ffmpeg").attr("constant_rate_factor"),
            s("HIGH"),
        );
    }
    if fmt == "JPEG" {
        b.if_(name("r").attr("film_transparent"), |t| {
            t.assign(
                name("info").at(s("warning")),
                s("JPEG has no alpha; use PNG/EXR for transparent renders"),
            );
        });
    }

    if o.cameras.is_empty() {
        b.set("cams", list(vec![name("sc").attr("camera")]));
    } else {
        let names = o.cameras.iter().map(|c| s(c)).collect();
        b.set(
            "cams",
            comp(
                name("bpy").attr("data").attr("objects").at(name("c")),
                name("c"),
                list(names),
                None,
            ),
        );
    }
    b.if_(name("cams").at(int(0)).identical_none(), |t| {
        t.raise(call(
            "ValueError",
            vec![pos(s("scene has no camera (see blender-lighting-lookdev)"))],
        ));
    });

    b.set("out", s(&o.out));
    b.set("base", call("bpy.path.abspath", vec![pos(name("out"))]));
    b.expr(call(
        "os.makedirs",
        vec![
            pos(call("os.path.dirname", vec![pos(name("base"))]).or(s("."))),
            crate::py::kw("exist_ok", boolean(true)),
        ],
    ));
    b.set("files", list(vec![]));
    b.set("times", list(vec![]));

    let bare = name("base").method("replace", vec![pos(s("####")), pos(s(""))]);
    b.for_(name("cam"), name("cams"), |c| {
        c.assign(name("sc").attr("camera"), name("cam"));
        c.assign(
            name("stem"),
            ternary(
                call("len", vec![pos(name("cams"))]).eq(int(1)),
                bare.clone(),
                bare.clone().add(name("cam").attr("name")).add(s("_")),
            ),
        );
        c.set("fr", frames_expr(&frames));
        if video {
            c.assign(name("sc").attr("frame_start"), name("fr").at(int(0)));
            c.assign(name("sc").attr("frame_end"), name("fr").at(int(-1)));
            c.assign(name("r").attr("filepath"), name("stem"));
            c.set("t", call("time.time", vec![]));
            c.expr(call(
                "bpy.ops.render.render",
                vec![crate::py::kw("animation", boolean(true))],
            ));
            c.expr(name("times").method(
                "append",
                vec![pos(call("time.time", vec![]).sub(name("t")))],
            ));
            c.expr(name("files").method("append", vec![pos(name("stem").add(s(ext)))]));
        } else {
            c.for_(name("f"), name("fr"), |f| {
                f.expr(name("sc").method("frame_set", vec![pos(name("f"))]));
                f.assign(
                    name("path"),
                    s("%s%04d%s").bin("%", tuple(vec![name("stem"), name("f"), s(ext)])),
                );
                f.assign(name("r").attr("filepath"), name("path"));
                f.set("t", call("time.time", vec![]));
                f.expr(call(
                    "bpy.ops.render.render",
                    vec![crate::py::kw("write_still", boolean(true))],
                ));
                f.expr(name("times").method(
                    "append",
                    vec![pos(call("time.time", vec![]).sub(name("t")))],
                ));
                f.expr(name("files").method("append", vec![pos(name("path"))]));
            });
        }
    });

    let all_exist = call(
        "all",
        vec![pos(comp(
            call("os.path.exists", vec![pos(name("f"))]),
            name("f"),
            name("files"),
            None,
        ))],
    );
    b.expr(name("info").method(
        "update",
        vec![pos(dict(vec![
            (s("ok"), if video { boolean(true) } else { all_exist }),
            (s("files"), name("files")),
            (
                s("sec_per_image"),
                call(
                    "round",
                    vec![
                        pos(call("sum", vec![pos(name("times"))]).div(call(
                            "max",
                            vec![pos(call("len", vec![pos(name("times"))])), pos(int(1))],
                        ))),
                        pos(int(2)),
                    ],
                ),
            ),
            (
                s("res"),
                list(vec![
                    name("r")
                        .attr("resolution_x")
                        .mul(name("r").attr("resolution_percentage"))
                        .floordiv(int(100)),
                    name("r")
                        .attr("resolution_y")
                        .mul(name("r").attr("resolution_percentage"))
                        .floordiv(int(100)),
                ]),
            ),
            (
                s("view"),
                name("sc").attr("view_settings").attr("view_transform"),
            ),
        ]))],
    ));
    b.expr(call("_emit", vec![pos(name("info"))]));
    Ok(b)
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    blender::execute(program(o)?, blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    fn base() -> Options {
        Options {
            engine: None,
            preset: Preset::Preview,
            res: None,
            percent: None,
            samples: None,
            out: "//render/####".into(),
            format: Format::Png,
            frames: None,
            cameras: vec![],
            view: None,
            look: None,
            transparent: None,
            device: Device::Gpu,
        }
    }

    #[test]
    fn frame_spec_expands_ranges_and_lists() -> anyhow::Result<()> {
        assert_eq!(parse_frames("1-3,7")?, vec![1, 2, 3, 7]);
        assert_eq!(parse_frames("12")?, vec![12]);
        assert!(parse_frames("5-3").is_err());
        Ok(())
    }

    #[test]
    fn gpu_backend_probe_continues_past_unsupported_backends() -> anyhow::Result<()> {
        let src = render(&program(&base())?);
        assert!(src.contains("except TypeError as _e:\n            continue"));
        assert!(!src.contains("break"));
        Ok(())
    }

    #[test]
    fn video_format_renders_an_animation_not_stills() -> anyhow::Result<()> {
        let mut o = base();
        o.format = Format::Mp4;
        o.frames = Some("1-10".into());
        let src = render(&program(&o)?);
        assert!(src.contains("bpy.ops.render.render(animation=True)"));
        assert!(!src.contains("write_still"));
        assert!(src.contains("'MPEG4'"));
        Ok(())
    }

    #[test]
    fn still_format_writes_each_frame_with_zero_padded_name() -> anyhow::Result<()> {
        let mut o = base();
        o.frames = Some("1,3".into());
        let src = render(&program(&o)?);
        assert!(src.contains("write_still=True"));
        assert!(src.contains("'%s%04d%s'"));
        Ok(())
    }
}
