//! Face shape-key toolkit: create ARKit-52 / viseme sets, split a symmetric key into L/R,
//! mirror a key across the X axis, report sculpt status, and wire driver controls.
//!
//! Name resolution (side swap, split names, the action list) is native Rust. The shape-key data
//! operations are Blender-side and are emitted at runtime as `bpy` calls; that part is residual
//! (`bpy` is Python-only). Only the flags actually given are emitted, so no runtime branching on
//! the CLI remains.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, pos, s, tuple,
};

pub const ARKIT: &[&str] = &[
    "browDownLeft",
    "browDownRight",
    "browInnerUp",
    "browOuterUpLeft",
    "browOuterUpRight",
    "cheekPuff",
    "cheekSquintLeft",
    "cheekSquintRight",
    "eyeBlinkLeft",
    "eyeBlinkRight",
    "eyeLookDownLeft",
    "eyeLookDownRight",
    "eyeLookInLeft",
    "eyeLookInRight",
    "eyeLookOutLeft",
    "eyeLookOutRight",
    "eyeLookUpLeft",
    "eyeLookUpRight",
    "eyeSquintLeft",
    "eyeSquintRight",
    "eyeWideLeft",
    "eyeWideRight",
    "jawForward",
    "jawLeft",
    "jawOpen",
    "jawRight",
    "mouthClose",
    "mouthDimpleLeft",
    "mouthDimpleRight",
    "mouthFrownLeft",
    "mouthFrownRight",
    "mouthFunnel",
    "mouthLeft",
    "mouthLowerDownLeft",
    "mouthLowerDownRight",
    "mouthPressLeft",
    "mouthPressRight",
    "mouthPucker",
    "mouthRight",
    "mouthRollLower",
    "mouthRollUpper",
    "mouthShrugLower",
    "mouthShrugUpper",
    "mouthSmileLeft",
    "mouthSmileRight",
    "mouthStretchLeft",
    "mouthStretchRight",
    "mouthUpperUpLeft",
    "mouthUpperUpRight",
    "noseSneerLeft",
    "noseSneerRight",
    "tongueOut",
];
pub const VISEMES: &[&str] = &[
    "viseme_sil",
    "viseme_PP",
    "viseme_FF",
    "viseme_TH",
    "viseme_DD",
    "viseme_kk",
    "viseme_CH",
    "viseme_SS",
    "viseme_nn",
    "viseme_RR",
    "viseme_aa",
    "viseme_E",
    "viseme_I",
    "viseme_O",
    "viseme_U",
];

/// Smallest blend width used by `split`, matching the original `max(falloff, 1e-6)`.
const MIN_FALLOFF: f64 = 1e-6;
/// Shape-key offsets below this count as unsculpted.
const UNSCULPTED_EPS: f64 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Create {
    Arkit,
    Visemes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Style {
    /// `<key>Left` / `<key>Right`.
    Arkit,
    /// `<key>.L` / `<key>.R`.
    Dot,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub mesh: String,
    pub create: Option<Create>,
    pub split: Option<String>,
    pub mirror: Option<String>,
    pub report: bool,
    pub drivers: Option<String>,
    pub falloff: f64,
    pub style: Style,
    pub save: Option<String>,
}

/// Mirror target: swap the side marker in the key name (`Left`↔`Right`, `.L`↔`.R`).
/// Mirrors the original precedence: `Left` first, then `Right`, then `.L`, else `.R`.
pub fn mirror_target(key: &str) -> Result<String> {
    let target = if key.contains("Left") {
        key.replace("Left", "Right")
    } else if key.contains("Right") {
        key.replace("Right", "Left")
    } else if key.contains(".L") {
        key.replace(".L", ".R")
    } else {
        key.replace(".R", ".L")
    };
    if target == key {
        bail!("key name has no Left/Right/.L/.R side");
    }
    Ok(target)
}

/// Output names of `split`: the left and right half of `key`.
pub fn split_names(key: &str, style: Style) -> (String, String) {
    match style {
        Style::Arkit => (format!("{key}Left"), format!("{key}Right")),
        Style::Dot => (format!("{key}.L"), format!("{key}.R")),
    }
}

/// `_co(kb)`: a key's vertex coordinates as an `(n, 3)` float32 array.
fn def_co(b: &mut Block) {
    b.def("_co", &["kb"], |d| {
        d.set(
            "a",
            call(
                "np.empty",
                vec![
                    pos(call("len", vec![pos(name("kb").attr("data"))]).mul(int(3))),
                    kw("dtype", name("np.float32")),
                ],
            ),
        );
        d.expr(
            name("kb")
                .attr("data")
                .method("foreach_get", vec![pos(s("co")), pos(name("a"))]),
        );
        d.ret(name("a").method("reshape", vec![pos(int(-1)), pos(int(3))]));
    });
}

/// Blender program. Emits `{"ok", "mesh", ...}` with the sections the flags asked for.
pub fn program(o: &Options) -> Result<Block> {
    let mut b = Block::new();
    b.import("numpy as np");
    def_co(&mut b);
    helpers::object_mode(&mut b);
    b.set(
        "_ob",
        name("bpy").attr("data").attr("objects").at(s(&o.mesh)),
    );
    b.if_(
        name("_ob").attr("data").attr("shape_keys").identical_none(),
        |t| {
            t.expr(name("_ob").method(
                "shape_key_add",
                vec![kw("name", s("Basis")), kw("from_mix", boolean(false))],
            ));
        },
    );
    b.set(
        "_kbs",
        name("_ob")
            .attr("data")
            .attr("shape_keys")
            .attr("key_blocks"),
    );
    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
            (s("mesh"), name("_ob").attr("name")),
        ]),
    );

    if let Some(create) = o.create {
        let names: Vec<&str> = match create {
            Create::Arkit => ARKIT.to_vec(),
            Create::Visemes => VISEMES.to_vec(),
        };
        b.set(
            "_made",
            comp(
                name("n"),
                name("n"),
                list(names.iter().map(|n| s(n)).collect()),
                Some(name("n").in_(name("_kbs")).not()),
            ),
        );
        b.for_(name("n"), name("_made"), |f| {
            f.expr(name("_ob").method(
                "shape_key_add",
                vec![kw("name", name("n")), kw("from_mix", boolean(false))],
            ));
        });
        b.assign(
            name("_out").at(s("created")),
            call("len", vec![pos(name("_made"))]),
        );
    }

    if let Some(key) = &o.split {
        let (left, right) = split_names(key, o.style);
        b.set("_src", name("_kbs").at(s(key)));
        b.set("_basis", call("_co", vec![pos(name("_kbs").at(int(0)))]));
        b.set(
            "_delta",
            call("_co", vec![pos(name("_src"))]).bin("-", name("_basis")),
        );
        b.set(
            "_x",
            name("_basis").at(tuple(vec![Expr::Slice(None, None), int(0)])),
        );
        let denom = 2.0 * o.falloff.max(MIN_FALLOFF);
        b.set(
            "_wl",
            call(
                "np.clip",
                vec![
                    pos(float(0.5).add(name("_x").div(float(denom)))),
                    pos(int(0)),
                    pos(int(1)),
                ],
            ),
        );
        let weights = [
            (name("_wl"), left.as_str()),
            (float(1.0).sub(name("_wl")), right.as_str()),
        ];
        for (w, out_name) in weights {
            let wcol = w.at(tuple(vec![Expr::Slice(None, None), Expr::None]));
            b.set(
                "_kb",
                name("_kbs")
                    .method("get", vec![pos(s(out_name))])
                    .or(name("_ob").method(
                        "shape_key_add",
                        vec![kw("name", s(out_name)), kw("from_mix", boolean(false))],
                    )),
            );
            b.expr(name("_kb").attr("data").method(
                "foreach_set",
                vec![
                    pos(s("co")),
                    pos(name("_basis").add(name("_delta").mul(wcol)).method("ravel", vec![])),
                ],
            ));
        }
        b.assign(name("_out").at(s("split")), list(vec![s(&left), s(&right)]));
    }

    if let Some(key) = &o.mirror {
        let target = mirror_target(key)?;
        b.set("_src", name("_kbs").at(s(key)));
        b.set("_old", name("_kbs").method("get", vec![pos(s(&target))]));
        b.if_(name("_old"), |t| {
            t.expr(name("_ob").method("shape_key_remove", vec![pos(name("_old"))]));
        });
        b.assign(
            name("_ob").attr("active_shape_key_index"),
            call("list", vec![pos(name("_kbs"))]).method("index", vec![pos(name("_src"))]),
        );
        b.with_(
            name("bpy").attr("context").method(
                "temp_override",
                vec![kw("object", name("_ob")), kw("active_object", name("_ob"))],
            ),
            None,
            |t| {
                t.expr(
                    name("bpy")
                        .attr("ops")
                        .attr("object")
                        .method("shape_key_add", vec![kw("from_mix", boolean(false))]),
                );
            },
        );
        b.set("_new", name("_ob").attr("active_shape_key"));
        b.expr(name("_new").attr("data").method(
            "foreach_set",
            vec![
                pos(s("co")),
                pos(call("_co", vec![pos(name("_src"))]).method("ravel", vec![])),
            ],
        ));
        b.assign(name("_new").attr("name"), s(&target));
        b.with_(
            name("bpy").attr("context").method(
                "temp_override",
                vec![kw("object", name("_ob")), kw("active_object", name("_ob"))],
            ),
            None,
            |t| {
                t.set(
                    "_res",
                    name("bpy")
                        .attr("ops")
                        .attr("object")
                        .method("shape_key_mirror", vec![kw("use_topology", boolean(false))]),
                );
            },
        );
        b.assign(
            name("_out").at(s("mirrored")),
            dict(vec![
                (s("from"), s(key)),
                (s("to"), s(&target)),
                (s("op"), call("list", vec![pos(name("_res"))])),
            ]),
        );
    }

    if let Some(ctrl_name) = &o.drivers {
        b.set(
            "_ctrl",
            name("bpy")
                .attr("data")
                .attr("objects")
                .method("get", vec![pos(s(ctrl_name))])
                .or(name("bpy")
                    .attr("data")
                    .attr("objects")
                    .method("new", vec![pos(s(ctrl_name)), pos(Expr::None)])),
        );
        b.if_(
            name("_ctrl")
                .attr("name")
                .in_(name("bpy").attr("context").attr("scene").attr("objects"))
                .not(),
            |t| {
                t.expr(
                    name("bpy")
                        .attr("context")
                        .attr("scene")
                        .attr("collection")
                        .attr("objects")
                        .method("link", vec![pos(name("_ctrl"))]),
                );
            },
        );
        b.set("_n", int(0));
        b.for_(
            name("kb"),
            call("list", vec![pos(name("_kbs"))]).at(Expr::Slice(Some(Box::new(int(1))), None)),
            |f| {
                f.assign(name("_ctrl").at(name("kb").attr("name")), float(0.0));
                f.set(
                    "_ui",
                    name("_ctrl").method("id_properties_ui", vec![pos(name("kb").attr("name"))]),
                );
                f.expr(name("_ui").method(
                    "update",
                    vec![
                        kw("min", float(0.0)),
                        kw("max", float(1.0)),
                        kw("soft_min", float(0.0)),
                        kw("soft_max", float(1.0)),
                    ],
                ));
                f.expr(name("kb").method("driver_remove", vec![pos(s("value"))]));
                f.set(
                    "_fc",
                    name("kb").method("driver_add", vec![pos(s("value"))]),
                );
                f.set("_d", name("_fc").attr("driver"));
                f.assign(name("_d").attr("type"), s("AVERAGE"));
                f.set("_v", name("_d").attr("variables").method("new", vec![]));
                f.assign(name("_v").attr("type"), s("SINGLE_PROP"));
                f.assign(
                    name("_v").attr("targets").at(int(0)).attr("id"),
                    name("_ctrl"),
                );
                f.assign(
                    name("_v").attr("targets").at(int(0)).attr("data_path"),
                    s("[\"").add(name("kb").attr("name")).add(s("\"]")),
                );
                f.aug(name("_n"), "+", int(1));
            },
        );
        b.assign(
            name("_out").at(s("drivers")),
            dict(vec![
                (s("controller"), name("_ctrl").attr("name")),
                (s("count"), name("_n")),
            ]),
        );
    }

    let report = o.report
        || (o.create.is_none() && o.split.is_none() && o.mirror.is_none() && o.drivers.is_none());
    if report {
        b.set("_basis", call("_co", vec![pos(name("_kbs").at(int(0)))]));
        b.set("_rows", dict(vec![]));
        b.for_(
            name("kb"),
            call("list", vec![pos(name("_kbs"))]).at(Expr::Slice(Some(Box::new(int(1))), None)),
            |f| {
                f.set(
                    "_d",
                    call(
                        "np.linalg.norm",
                        vec![
                            pos(call("_co", vec![pos(name("kb"))]).bin("-", name("_basis"))),
                            kw("axis", int(1)),
                        ],
                    ),
                );
                f.assign(
                    name("_rows").at(name("kb").attr("name")),
                    call(
                        "round",
                        vec![
                            pos(call("float", vec![pos(name("_d").method("max", vec![]))])),
                            pos(int(5)),
                        ],
                    ),
                );
            },
        );
        b.assign(
            name("_out").at(s("keys")),
            call("len", vec![pos(name("_kbs"))]).sub(int(1)),
        );
        // Keys whose max offset from Basis is below the epsilon are unsculpted.
        let unsculpted = comp(
            name("k"),
            tuple(vec![name("k"), name("v")]),
            name("_rows").method("items", vec![]),
            Some(name("v").lt(float(UNSCULPTED_EPS))),
        );
        b.assign(name("_out").at(s("unsculpted")), unsculpted);
        let max_offset = crate::py::Expr::Comp {
            elt: Box::new(tuple(vec![name("k"), name("v")])),
            target: Box::new(tuple(vec![name("k"), name("v")])),
            iter: Box::new(name("_rows").method("items", vec![])),
            cond: Some(Box::new(name("v").ge(float(UNSCULPTED_EPS)))),
        };
        b.assign(
            name("_out").at(s("max_offset")),
            call("dict", vec![pos(max_offset)]),
        );
        if o.create == Some(Create::Arkit) {
            b.assign(
                name("_out").at(s("arkit_missing")),
                comp(
                    name("n"),
                    name("n"),
                    list(ARKIT.iter().map(|n| s(n)).collect()),
                    Some(name("n").in_(name("_kbs")).not()),
                ),
            );
        } else {
            b.if_(
                call(
                    "any",
                    vec![pos(comp(
                        name("k"),
                        name("k"),
                        list(ARKIT.iter().map(|n| s(n)).collect()),
                        Some(name("k").in_(name("_kbs"))),
                    ))],
                ),
                |t| {
                    t.assign(
                        name("_out").at(s("arkit_missing")),
                        comp(
                            name("n"),
                            name("n"),
                            list(ARKIT.iter().map(|n| s(n)).collect()),
                            Some(name("n").in_(name("_kbs")).not()),
                        ),
                    );
                },
            );
        }
    }

    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
        b.assign(name("_out").at(s("saved")), s(path));
    }
    b.expr(call("_emit", vec![pos(name("_out"))]));
    Ok(b)
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    blender::execute(program(o)?, blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    #[test]
    fn mirror_swaps_side_marker() -> anyhow::Result<()> {
        assert_eq!(mirror_target("browDownLeft")?, "browDownRight");
        assert_eq!(mirror_target("browDownRight")?, "browDownLeft");
        assert_eq!(mirror_target("eye.L")?, "eye.R");
        assert_eq!(mirror_target("eye.R")?, "eye.L");
        Ok(())
    }

    #[test]
    fn mirror_rejects_unsided_key() {
        assert!(mirror_target("jawOpen").is_err());
    }

    #[test]
    fn split_names_follow_style() {
        assert_eq!(
            split_names("eyeBlink", Style::Arkit),
            ("eyeBlinkLeft".into(), "eyeBlinkRight".into())
        );
        assert_eq!(
            split_names("eyeBlink", Style::Dot),
            ("eyeBlink.L".into(), "eyeBlink.R".into())
        );
    }

    #[test]
    fn split_program_uses_clamped_falloff_width() -> anyhow::Result<()> {
        let o = Options {
            mesh: "Head".into(),
            create: None,
            split: Some("eyeBlink".into()),
            mirror: None,
            report: false,
            drivers: None,
            falloff: 0.0,
            style: Style::Arkit,
            save: None,
        };
        let src = render(&program(&o)?);
        assert!(
            src.contains("_wl = np.clip((0.5 + (_x / 0.000002)), 0, 1)"),
            "{src}"
        );
        assert!(src.contains("_basis = _co(_kbs[0])"), "{src}");
        assert!(src.contains("_x = _basis[:, 0]"), "{src}");
        Ok(())
    }

    #[test]
    fn report_is_default_when_no_action_flag() -> anyhow::Result<()> {
        let o = Options {
            mesh: "Head".into(),
            create: None,
            split: None,
            mirror: None,
            report: false,
            drivers: None,
            falloff: 0.02,
            style: Style::Arkit,
            save: None,
        };
        assert!(render(&program(&o)?).contains("'unsculpted'"));
        Ok(())
    }
}
