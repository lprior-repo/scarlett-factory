//! Hard-surface modifier stack (port of `blender-hardsurface-modeling/scripts/apply_stack.py`):
//! booleans, Bevel, and the preset finish (Weighted Normal, or Subdivision + Smooth by Angle),
//! optional Triangulate and apply. Runs Blender-side as emitted `bpy` calls.

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, pos, s, ternary,
};

/// Prefix of every modifier this tool owns; re-running replaces them.
const PREFIX: &str = "HS_";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Preset {
    /// games: booleans -> Bevel(angle, harden normals) -> Weighted Normal(keep sharp)
    Midpoly,
    /// renders: booleans -> Bevel(1 seg, support edge) -> Subdivision(2) + Smooth by Angle
    Subd,
    /// renders: booleans -> Bevel(4 seg, arc miter) -> Weighted Normal
    Render,
}

impl Preset {
    fn label(self) -> &'static str {
        match self {
            Preset::Midpoly => "midpoly",
            Preset::Subd => "subd",
            Preset::Render => "render",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Solver {
    #[value(name = "EXACT")]
    Exact,
    #[value(name = "MANIFOLD")]
    Manifold,
    #[value(name = "FLOAT")]
    Float,
}

impl Solver {
    fn blender(self) -> &'static str {
        match self {
            Solver::Exact => "EXACT",
            Solver::Manifold => "MANIFOLD",
            Solver::Float => "FLOAT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Operation {
    #[value(name = "DIFFERENCE")]
    Difference,
    #[value(name = "UNION")]
    Union,
    #[value(name = "INTERSECT")]
    Intersect,
}

impl Operation {
    fn blender(self) -> &'static str {
        match self {
            Operation::Difference => "DIFFERENCE",
            Operation::Union => "UNION",
            Operation::Intersect => "INTERSECT",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub objects: Vec<String>,
    pub preset: Preset,
    /// Bevel width in metres; `None` (or 0) means 1% of the object's largest dimension.
    pub width: Option<f64>,
    pub segments: Option<i64>,
    pub angle: f64,
    pub cutters: Vec<String>,
    pub solver: Solver,
    pub operation: Operation,
    pub triangulate: bool,
    pub apply: bool,
    pub save: Option<String>,
}

impl Options {
    /// `segments or <preset default>`: a `None` or `0` falls back to the preset default.
    fn bevel_segments(&self) -> i64 {
        self.segments
            .filter(|&n| n != 0)
            .unwrap_or(match self.preset {
                Preset::Subd => 1,
                Preset::Midpoly => 3,
                Preset::Render => 4,
            })
    }

    /// `width or max(ob.dimensions) * 0.01 / max(max(ob.scale), 1e-6)`.
    fn bevel_width(&self) -> Expr {
        match self.width.filter(|&w| w != 0.0) {
            Some(w) => float(w),
            None => call("max", vec![pos(name("_ob").attr("dimensions"))])
                .mul(float(0.01))
                .div(call(
                    "max",
                    vec![
                        pos(call("max", vec![pos(name("_ob").attr("scale"))])),
                        pos(float(1e-6)),
                    ],
                )),
        }
    }
}

/// `ob.modifiers.new(name, type)`.
fn new_modifier(modifier_name: Expr, kind: &str) -> Expr {
    name("_ob")
        .attr("modifiers")
        .method("new", vec![pos(modifier_name), pos(s(kind))])
}

/// `bpy.context.temp_override(object=ob, active_object=ob, selected_objects=[ob], ...)`.
fn temp_override_ob() -> Expr {
    name("bpy").attr("context").method(
        "temp_override",
        vec![
            kw("object", name("_ob")),
            kw("active_object", name("_ob")),
            kw("selected_objects", list(vec![name("_ob")])),
            kw("selected_editable_objects", list(vec![name("_ob")])),
        ],
    )
}

/// `[m.name for m in ob.modifiers if m.name.startswith(PREFIX)]`, element `elt` over `m`.
fn own_modifiers(elt: Expr) -> Expr {
    comp(
        elt,
        name("m"),
        name("_ob").attr("modifiers"),
        Some(
            name("m")
                .attr("name")
                .method("startswith", vec![pos(s(PREFIX))]),
        ),
    )
}

/// Blender program. Emits `{"ok", "preset", "objects": {name: {...}}, "saved"?}`.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    helpers::def_mesh_tris(&mut b);
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", &o.objects, &["MESH"]);
    b.set(
        "_cuts",
        comp(
            name("bpy").attr("data").attr("objects").at(name("n")),
            name("n"),
            list(o.cutters.iter().map(|c| s(c)).collect()),
            None,
        ),
    );
    b.for_(name("_c"), name("_cuts"), |f| {
        f.assign(name("_c").attr("display_type"), s("WIRE"));
        f.assign(name("_c").attr("hide_render"), boolean(true));
        f.assign(name("_c").attr("visible_shadow"), boolean(false));
    });
    b.set("_report", dict(vec![]));
    b.for_(name("_ob"), name("_obs"), |f| {
        f.if_(name("_ob").in_(name("_cuts")).not(), |g| {
            // Remove our previous modifiers (names listed first: the list is built before removal).
            g.for_(name("_m"), own_modifiers(name("m")), |h| {
                h.expr(
                    name("_ob")
                        .attr("modifiers")
                        .method("remove", vec![pos(name("_m"))]),
                );
            });
            // _smooth_faces: harden normals / weighted normals need smooth shading.
            g.set(
                "_sharp",
                name("_ob")
                    .attr("data")
                    .attr("attributes")
                    .method("get", vec![pos(s("sharp_face"))]),
            );
            g.if_(name("_sharp").not_identical_none(), |h| {
                h.expr(
                    name("_ob")
                        .attr("data")
                        .attr("attributes")
                        .method("remove", vec![pos(name("_sharp"))]),
                );
            });
            g.set("_w", o.bevel_width());
            g.for_(name("_c"), name("_cuts"), |h| {
                h.set(
                    "_bool",
                    new_modifier(
                        s(PREFIX).add(s("Bool_")).add(name("_c").attr("name")),
                        "BOOLEAN",
                    ),
                );
                h.assign(name("_bool").attr("object"), name("_c"));
                h.assign(name("_bool").attr("operation"), s(o.operation.blender()));
                h.assign(name("_bool").attr("solver"), s(o.solver.blender()));
            });
            g.set("_bev", new_modifier(s(&format!("{PREFIX}Bevel")), "BEVEL"));
            g.assign(name("_bev").attr("width"), name("_w"));
            g.assign(name("_bev").attr("limit_method"), s("ANGLE"));
            g.assign(
                name("_bev").attr("angle_limit"),
                float(o.angle.to_radians()),
            );
            g.assign(name("_bev").attr("use_clamp_overlap"), boolean(true));
            g.assign(name("_bev").attr("miter_outer"), s("MITER_ARC"));
            if o.preset == Preset::Subd {
                g.assign(name("_bev").attr("segments"), int(o.bevel_segments()));
                g.set("_sub", new_modifier(s(&format!("{PREFIX}Subd")), "SUBSURF"));
                g.assign(name("_sub").attr("levels"), int(2));
                g.assign(name("_sub").attr("render_levels"), int(2));
                g.with_(temp_override_ob(), None, |h| {
                    h.expr(name("bpy").attr("ops").attr("object").method(
                        "shade_auto_smooth",
                        vec![kw("angle", float(o.angle.to_radians()))],
                    ));
                });
                g.assign(
                    name("_ob").attr("modifiers").at(int(-1)).attr("name"),
                    s(&format!("{PREFIX}SmoothByAngle")),
                );
            } else {
                g.assign(name("_bev").attr("segments"), int(o.bevel_segments()));
                g.assign(name("_bev").attr("profile"), float(0.5));
                g.assign(name("_bev").attr("harden_normals"), boolean(true));
                g.set(
                    "_wn",
                    new_modifier(s(&format!("{PREFIX}WeightedNormal")), "WEIGHTED_NORMAL"),
                );
                g.assign(name("_wn").attr("mode"), s("FACE_AREA"));
                g.assign(name("_wn").attr("weight"), int(50));
                g.assign(name("_wn").attr("keep_sharp"), boolean(true));
            }
            if o.triangulate {
                g.set(
                    "_t",
                    new_modifier(s(&format!("{PREFIX}Triangulate")), "TRIANGULATE"),
                );
                g.assign(name("_t").attr("keep_custom_normals"), boolean(true));
                g.assign(name("_t").attr("quad_method"), s("BEAUTY"));
                g.assign(name("_t").attr("ngon_method"), s("BEAUTY"));
            }
            g.set(
                "_before",
                call("_mesh_tris", vec![pos(name("_ob")), pos(boolean(false))]),
            );
            g.set(
                "_after",
                call("_mesh_tris", vec![pos(name("_ob")), pos(boolean(true))]),
            );
            g.set("_applied", list(vec![]));
            if o.apply {
                // Names first: a modifier struct is freed once applied.
                g.for_(name("_nm"), own_modifiers(name("m").attr("name")), |h| {
                    h.with_(temp_override_ob(), None, |k| {
                        k.set(
                            "_res",
                            name("bpy")
                                .attr("ops")
                                .attr("object")
                                .method("modifier_apply", vec![kw("modifier", name("_nm"))]),
                        );
                    });
                    h.expr(name("_applied").method(
                        "append",
                        vec![pos(ternary(
                            name("_res").eq(call("set", vec![pos(list(vec![s("FINISHED")]))])),
                            name("_nm"),
                            s("FAILED:").add(name("_nm")),
                        ))],
                    ));
                });
            }
            g.assign(
                name("_report").at(name("_ob").attr("name")),
                dict(vec![
                    (
                        s("bevel_width"),
                        call("round", vec![pos(name("_w")), pos(int(5))]),
                    ),
                    (s("tris_base"), name("_before")),
                    (s("tris_final"), name("_after")),
                    (
                        s("stack"),
                        comp(
                            name("m").attr("name"),
                            name("m"),
                            name("_ob").attr("modifiers"),
                            None,
                        ),
                    ),
                    (s("applied"), name("_applied")),
                ]),
            );
        });
    });
    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
            (s("preset"), s(o.preset.label())),
            (s("objects"), name("_report")),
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

    fn base(preset: Preset) -> Options {
        Options {
            objects: vec!["Body".into()],
            preset,
            width: None,
            segments: None,
            angle: 30.0,
            cutters: vec![],
            solver: Solver::Exact,
            operation: Operation::Difference,
            triangulate: false,
            apply: false,
            save: None,
        }
    }

    #[test]
    fn subd_preset_adds_subsurf_and_no_weighted_normal() {
        let src = render(&program(&base(Preset::Subd)));
        assert!(src.contains("SUBSURF"));
        assert!(src.contains("shade_auto_smooth"));
        assert!(!src.contains("WEIGHTED_NORMAL"));
    }

    #[test]
    fn midpoly_uses_weighted_normal_and_applies_only_when_asked() {
        let plain = render(&program(&base(Preset::Midpoly)));
        assert!(plain.contains("WEIGHTED_NORMAL"));
        assert!(!plain.contains("modifier_apply"));
        let applied = render(&program(&Options {
            apply: true,
            ..base(Preset::Midpoly)
        }));
        assert!(applied.contains("modifier_apply"));
    }
}
