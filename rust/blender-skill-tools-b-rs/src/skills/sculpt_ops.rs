//! Headless-safe sculpt preparation and procedural "sculpt" ops (port of
//! `blender-sculpting/scripts/sculpt_ops.py`). Sculpt Mode crashes in `-b`, so every op is
//! object-level: voxel remesh, mirror, Multires subdivision, displacement, smoothing, apply.
//!
//! Ops are parsed up front (`remesh=0.02`, `symmetrize=+X`, ...), so an unknown op or a bad value
//! fails before Blender starts. Each object then gets the ops in the order given.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::helpers::{self, first_or_none};
use crate::py::{
    Block, Expr, boolean, call, comp, dict, float, int, kw, list, name, pos, s, ternary,
};

/// Mirror axis for `symmetrize=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    PosX,
    NegX,
    PosY,
    NegY,
    PosZ,
    NegZ,
}

impl Axis {
    fn parse(v: &str) -> Result<Self> {
        Ok(match v {
            "+X" | "" => Axis::PosX,
            "-X" => Axis::NegX,
            "+Y" => Axis::PosY,
            "-Y" => Axis::NegY,
            "+Z" => Axis::PosZ,
            "-Z" => Axis::NegZ,
            other => bail!("unknown symmetrize axis {other:?} (use +X|-X|+Y|-Y|+Z|-Z)"),
        })
    }

    fn blender(self) -> &'static str {
        match self {
            Axis::PosX => "POSITIVE_X",
            Axis::NegX => "NEGATIVE_X",
            Axis::PosY => "POSITIVE_Y",
            Axis::NegY => "NEGATIVE_Y",
            Axis::PosZ => "POSITIVE_Z",
            Axis::NegZ => "NEGATIVE_Z",
        }
    }
}

/// One parsed `key=value` op.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// Voxel remesh at this voxel size (m); fuses parts, uniform topology.
    Remesh(f64),
    /// Mirror one side onto the other.
    Symmetrize(Axis),
    /// Add (or reuse) Multires and Catmull-Clark subdivide this many times.
    Multires(i64),
    /// Push the surface along its normals by this distance (m).
    Inflate(f64),
    /// Cloud-noise displacement: strength (m) and noise scale.
    Detail { strength: f64, scale: f64 },
    /// Volume-preserving Laplacian smooth with this many iterations.
    Smooth(i64),
    /// Apply every modifier except Multires.
    Apply,
}

/// A parsed op with its original spelling (echoed back in the result).
#[derive(Debug, Clone, PartialEq)]
pub struct Op {
    pub raw: String,
    pub kind: Kind,
}

fn parse_float(v: &str, op: &str) -> Result<f64> {
    v.trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("{op}: expected a number, got {v:?}"))
}

fn parse_int(v: &str, op: &str) -> Result<i64> {
    v.trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("{op}: expected an integer, got {v:?}"))
}

impl Op {
    /// Parses `key[=value]`, the same forms `sculpt_ops.py` accepted.
    pub fn parse(raw: &str) -> Result<Self> {
        let (key, v) = raw.split_once('=').unwrap_or((raw, ""));
        let kind = match key {
            "remesh" => Kind::Remesh(parse_float(v, key)?),
            "symmetrize" => Kind::Symmetrize(Axis::parse(v)?),
            "multires" => Kind::Multires(parse_int(v, key)?),
            "inflate" => Kind::Inflate(parse_float(v, key)?),
            "detail" => {
                let Some((strength, scale)) = v.split_once(',') else {
                    bail!("detail: expected STR,SCALE, got {v:?}");
                };
                Kind::Detail {
                    strength: parse_float(strength, key)?,
                    scale: parse_float(scale, key)?,
                }
            }
            "smooth" => Kind::Smooth(parse_int(v, key)?),
            "apply" => Kind::Apply,
            _ => bail!("unknown op {raw}"),
        };
        Ok(Op {
            raw: raw.to_owned(),
            kind,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Mesh objects; empty means selected, else visible meshes.
    pub objects: Vec<String>,
    pub ops: Vec<Op>,
    pub save: Option<String>,
}

/// `bpy.ops.<group>.<func>(args)`.
fn op(group: &str, func: &str, args: Vec<crate::py::Arg>) -> Expr {
    name("bpy").attr("ops").attr(group).method(func, args)
}

/// `_ctx(<ob>)`: the temp override for `ob`.
fn ctx(ob: &str) -> Expr {
    call("_ctx", vec![pos(name(ob))])
}

/// `ob.modifiers.new(<label>, <kind>)` on the current object `_ob`.
fn new_modifier(label: &str, kind: &str) -> Expr {
    name("_ob")
        .attr("modifiers")
        .method("new", vec![pos(s(label)), pos(s(kind))])
}

/// `_apply(ob, keep_multires)`: applies each modifier in turn; names are snapshotted first.
fn def_apply(b: &mut Block) {
    b.def("_apply", &["ob", "keep_multires"], |d| {
        d.set(
            "_names",
            comp(
                name("m").attr("name"),
                name("m"),
                name("ob").attr("modifiers"),
                Some(
                    name("keep_multires")
                        .and(name("m").attr("type").eq(s("MULTIRES")))
                        .not(),
                ),
            ),
        );
        d.for_(name("_n"), name("_names"), |f| {
            f.with_(ctx("ob"), None, |w| {
                w.expr(op(
                    "object",
                    "modifier_apply",
                    vec![kw("modifier", name("_n"))],
                ));
            });
        });
    });
}

/// Emits one op against the current object `_ob`.
fn emit_op(g: &mut Block, kind: &Kind) {
    match *kind {
        Kind::Remesh(size) => {
            g.expr(call("_apply", vec![pos(name("_ob")), pos(boolean(false))]));
            g.assign(
                name("_ob").attr("data").attr("remesh_voxel_size"),
                float(size),
            );
            g.assign(
                name("_ob").attr("data").attr("use_remesh_preserve_volume"),
                boolean(true),
            );
            g.with_(ctx("_ob"), None, |w| {
                w.expr(op("object", "voxel_remesh", vec![]));
            });
        }
        Kind::Symmetrize(axis) => {
            g.set("_sel", list(vec![name("_ob")]));
            helpers::select_only(g, "_sel");
            g.expr(op("object", "mode_set", vec![kw("mode", s("EDIT"))]));
            g.expr(op("mesh", "select_all", vec![kw("action", s("SELECT"))]));
            g.expr(op(
                "mesh",
                "symmetrize",
                vec![kw("direction", s(axis.blender()))],
            ));
            g.expr(op("object", "mode_set", vec![kw("mode", s("OBJECT"))]));
        }
        Kind::Multires(levels) => {
            let existing = comp(
                name("m"),
                name("m"),
                name("_ob").attr("modifiers"),
                Some(name("m").attr("type").eq(s("MULTIRES"))),
            );
            g.set(
                "_m",
                first_or_none(existing).or(new_modifier("Multires", "MULTIRES")),
            );
            g.for_(name("_"), call("range", vec![pos(int(levels))]), |f| {
                f.with_(ctx("_ob"), None, |w| {
                    w.expr(op(
                        "object",
                        "multires_subdivide",
                        vec![
                            kw("modifier", name("_m").attr("name")),
                            kw("mode", s("CATMULL_CLARK")),
                        ],
                    ));
                });
            });
            g.set("_t", name("_m").attr("total_levels"));
            g.assign(name("_m").attr("levels"), name("_t"));
            g.assign(name("_m").attr("sculpt_levels"), name("_t"));
            g.assign(name("_m").attr("render_levels"), name("_t"));
        }
        Kind::Inflate(distance) => {
            g.set("_d", new_modifier("Inflate", "DISPLACE"));
            g.assign(name("_d").attr("mid_level"), float(0.0));
            g.assign(name("_d").attr("strength"), float(distance));
        }
        Kind::Detail { strength, scale } => {
            g.set(
                "_tex",
                name("bpy").attr("data").attr("textures").method(
                    "new",
                    vec![
                        pos(name("_ob").attr("name").add(s("_detail"))),
                        pos(s("CLOUDS")),
                    ],
                ),
            );
            g.assign(name("_tex").attr("noise_scale"), float(scale));
            g.assign(name("_tex").attr("noise_depth"), int(4));
            g.set("_d", new_modifier("Detail", "DISPLACE"));
            g.assign(name("_d").attr("texture"), name("_tex"));
            g.assign(name("_d").attr("strength"), float(strength));
            g.assign(name("_d").attr("texture_coords"), s("LOCAL"));
        }
        Kind::Smooth(iterations) => {
            g.set("_s", new_modifier("Smooth", "LAPLACIANSMOOTH"));
            g.assign(name("_s").attr("iterations"), int(iterations));
            g.assign(name("_s").attr("lambda_factor"), float(0.5));
            g.assign(name("_s").attr("use_volume_preserve"), boolean(true));
        }
        Kind::Apply => {
            g.expr(call("_apply", vec![pos(name("_ob")), pos(boolean(true))]));
        }
    }
}

/// Blender program. Emits `{"ok", "objects": {name: {ops, base_faces, evaluated_tris,
/// multires_levels, stack}}, "saved"?}`.
pub fn program(o: &Options) -> Block {
    let mut b = Block::new();
    helpers::def_mesh_tris(&mut b);
    helpers::def_ctx(&mut b);
    def_apply(&mut b);
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", &o.objects, &["MESH"]);
    let labels: Vec<Expr> = o.ops.iter().map(|op| s(&op.raw)).collect();
    b.set("_report", dict(vec![]));
    b.for_(name("_ob"), name("_obs"), |g| {
        for op in &o.ops {
            emit_op(g, &op.kind);
        }
        g.expr(
            name("bpy")
                .attr("context")
                .attr("view_layer")
                .method("update", vec![]),
        );
        g.set(
            "_mr",
            first_or_none(comp(
                name("m"),
                name("m"),
                name("_ob").attr("modifiers"),
                Some(name("m").attr("type").eq(s("MULTIRES"))),
            )),
        );
        g.assign(
            name("_report").at(name("_ob").attr("name")),
            dict(vec![
                (s("ops"), list(labels.clone())),
                (
                    s("base_faces"),
                    call("len", vec![pos(name("_ob").attr("data").attr("polygons"))]),
                ),
                (
                    s("evaluated_tris"),
                    call("_mesh_tris", vec![pos(name("_ob")), pos(boolean(true))]),
                ),
                (
                    s("multires_levels"),
                    ternary(name("_mr"), name("_mr").attr("total_levels"), int(0)),
                ),
                (
                    s("stack"),
                    comp(
                        name("m").attr("name"),
                        name("m"),
                        name("_ob").attr("modifiers"),
                        None,
                    ),
                ),
            ]),
        );
    });
    b.set(
        "_out",
        dict(vec![
            (s("ok"), boolean(true)),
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

    fn opts(ops: &[&str]) -> Result<Options> {
        Ok(Options {
            objects: vec!["Blob".into()],
            ops: ops.iter().map(|o| Op::parse(o)).collect::<Result<_>>()?,
            save: None,
        })
    }

    #[test]
    fn symmetrize_defaults_to_positive_x() -> anyhow::Result<()> {
        assert_eq!(Op::parse("symmetrize")?.kind, Kind::Symmetrize(Axis::PosX));
        assert_eq!(
            Op::parse("symmetrize=-Z")?.kind,
            Kind::Symmetrize(Axis::NegZ)
        );
        Ok(())
    }

    #[test]
    fn rejects_unknown_op_and_bad_values_before_blender_runs() {
        assert!(Op::parse("melt=3").is_err());
        assert!(Op::parse("symmetrize=+W").is_err());
        assert!(Op::parse("remesh=fine").is_err());
        assert!(Op::parse("detail=0.01").is_err());
    }

    #[test]
    fn detail_splits_strength_and_scale() -> anyhow::Result<()> {
        assert_eq!(
            Op::parse("detail=0.01,0.05")?.kind,
            Kind::Detail {
                strength: 0.01,
                scale: 0.05
            }
        );
        Ok(())
    }

    #[test]
    fn multires_emits_catmull_clark_subdivide_per_level() -> anyhow::Result<()> {
        let src = render(&program(&opts(&["multires=3"])?));
        assert!(src.contains("range(3)"));
        assert!(src.contains("mode='CATMULL_CLARK'"));
        Ok(())
    }

    #[test]
    fn apply_op_skips_multires_modifiers() -> anyhow::Result<()> {
        let src = render(&program(&opts(&["apply"])?));
        assert!(src.contains("_apply(_ob, True)"));
        assert!(src.contains("'MULTIRES'"));
        Ok(())
    }
}
