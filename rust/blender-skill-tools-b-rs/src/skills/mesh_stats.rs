//! Budget report: triangles/vertices per object, materials (draw calls), textures and VRAM, checked
//! against a platform budget. Blender emits raw per-object facts; the budget arithmetic is Rust.

use std::collections::BTreeSet;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::blender::{self, emit_result};
use crate::helpers;
use crate::py::{Block, call, comp, dict, int, list, name, pos, s, ternary};
use crate::pyrepr::list_repr;

/// Per-asset guidance, not hard engine limits.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub char_tris: u64,
    pub prop_tris: u64,
    pub materials: usize,
    pub tex: u64,
    pub bones: Option<u64>,
}

/// Platform budgets, by `--budget` name.
pub fn budget(name: &str) -> Option<Limits> {
    Some(match name {
        "mobile" => Limits {
            char_tris: 15000,
            prop_tris: 3000,
            materials: 2,
            tex: 1024,
            bones: Some(75),
        },
        "roblox" => Limits {
            char_tris: 10742,
            prop_tris: 20000,
            materials: 1,
            tex: 1024,
            bones: None,
        },
        "web" => Limits {
            char_tris: 30000,
            prop_tris: 10000,
            materials: 2,
            tex: 2048,
            bones: Some(100),
        },
        "vr" => Limits {
            char_tris: 40000,
            prop_tris: 10000,
            materials: 3,
            tex: 2048,
            bones: Some(100),
        },
        "console" => Limits {
            char_tris: 80000,
            prop_tris: 30000,
            materials: 4,
            tex: 4096,
            bones: Some(250),
        },
        "pc" => Limits {
            char_tris: 150000,
            prop_tris: 50000,
            materials: 6,
            tex: 4096,
            bones: Some(300),
        },
        _ => return None,
    })
}

pub const BUDGET_NAMES: [&str; 6] = ["mobile", "roblox", "console", "pc", "vr", "web"];

/// Raw facts emitted by the Blender program, one entry per object.
#[derive(Deserialize)]
pub struct ObjectFacts {
    pub name: String,
    pub tris: u64,
    pub verts: u64,
    pub materials: Vec<String>,
    pub modifiers: Vec<String>,
    pub uv_maps: u64,
    pub shape_keys: u64,
    /// Bone count of every armature modifier that has an object.
    pub arm_bones: Vec<u64>,
}

#[derive(Deserialize)]
pub struct ImageFacts {
    pub name: String,
    pub size: [u64; 2],
    pub float: bool,
}

#[derive(Deserialize)]
pub struct Facts {
    pub objects: Vec<ObjectFacts>,
    pub images: Vec<ImageFacts>,
}

/// Blender program: gather per-object and per-image facts into `_rows` / `_imgs`.
pub fn program(objects: &[String]) -> Block {
    let mut b = Block::new();
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_obs", objects, &["MESH"]);
    b.set("_rows", list(vec![]));
    b.set("_imgs", dict(vec![]));
    b.for_(name("ob"), name("_obs"), |f| {
        let depsgraph = name("bpy")
            .attr("context")
            .method("evaluated_depsgraph_get", vec![]);
        f.set(
            "_eo",
            name("ob").method("evaluated_get", vec![pos(depsgraph)]),
        );
        f.set("_me", name("_eo").method("to_mesh", vec![]));
        f.expr(name("_me").method("calc_loop_triangles", vec![]));
        f.set(
            "_t",
            call("len", vec![pos(name("_me").attr("loop_triangles"))]),
        );
        f.set("_v", call("len", vec![pos(name("_me").attr("vertices"))]));
        f.expr(name("_eo").method("to_mesh_clear", vec![]));
        f.for_(name("_slot"), name("ob").attr("material_slots"), |g| {
            g.if_(
                name("_slot")
                    .attr("material")
                    .and(name("_slot").attr("material").attr("node_tree")),
                |h| {
                    h.for_(
                        name("_n"),
                        name("_slot")
                            .attr("material")
                            .attr("node_tree")
                            .attr("nodes"),
                        |k| {
                            k.if_(
                                name("_n")
                                    .attr("type")
                                    .eq(s("TEX_IMAGE"))
                                    .and(name("_n").attr("image")),
                                |m| {
                                    m.assign(
                                        name("_imgs").at(name("_n").attr("image").attr("name")),
                                        dict(vec![
                                            (s("name"), name("_n").attr("image").attr("name")),
                                            (
                                                s("size"),
                                                call(
                                                    "list",
                                                    vec![pos(name("_n")
                                                        .attr("image")
                                                        .attr("size"))],
                                                ),
                                            ),
                                            (s("float"), name("_n").attr("image").attr("is_float")),
                                        ]),
                                    );
                                },
                            );
                        },
                    );
                },
            );
        });
        let material_names = comp(
            name("_slot").attr("material").attr("name"),
            name("_slot"),
            name("ob").attr("material_slots"),
            Some(name("_slot").attr("material")),
        );
        let modifier_types = comp(
            name("_m").attr("type"),
            name("_m"),
            name("ob").attr("modifiers"),
            None,
        );
        let arm_bones = comp(
            call(
                "len",
                vec![pos(name("_m").attr("object").attr("data").attr("bones"))],
            ),
            name("_m"),
            name("ob").attr("modifiers"),
            Some(
                name("_m")
                    .attr("type")
                    .eq(s("ARMATURE"))
                    .and(name("_m").attr("object")),
            ),
        );
        let shape_keys = ternary(
            name("ob").attr("data").attr("shape_keys"),
            call(
                "len",
                vec![pos(name("ob")
                    .attr("data")
                    .attr("shape_keys")
                    .attr("key_blocks"))],
            ),
            int(0),
        );
        f.expr(name("_rows").method(
            "append",
            vec![pos(dict(vec![
                (s("name"), name("ob").attr("name")),
                (s("tris"), name("_t")),
                (s("verts"), name("_v")),
                (s("materials"), material_names),
                (s("modifiers"), modifier_types),
                (
                    s("uv_maps"),
                    call("len", vec![pos(name("ob").attr("data").attr("uv_layers"))]),
                ),
                (s("shape_keys"), shape_keys),
                (s("arm_bones"), arm_bones),
            ]))],
        ));
    });
    b.push(emit_result(vec![
        ("objects", name("_rows")),
        (
            "images",
            call("list", vec![pos(name("_imgs").method("values", vec![]))]),
        ),
    ]));
    b
}

/// VRAM of an uncompressed image: w*h*bytes-per-pixel*4/3 (mip chain upper bound).
fn vram_bytes(size: [u64; 2], float: bool) -> f64 {
    let bpp = if float { 16.0 } else { 4.0 };
    (size[0] * size[1]) as f64 * bpp * 4.0 / 3.0
}

/// Python `round(x, 1)` for report values.
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Builds the report from the emitted facts. `budget` is the optional `--budget` name.
pub fn report(facts: &Facts, budget_name: Option<&str>) -> Result<Value> {
    let mut per = Map::new();
    let mut mats: BTreeSet<&str> = BTreeSet::new();
    let mut total_tris = 0u64;
    let mut total_verts = 0u64;
    let mut draw_calls = 0u64;
    let mut is_char = false;
    let mut bones = 0u64;
    for ob in &facts.objects {
        mats.extend(ob.materials.iter().map(String::as_str));
        let unique_mats: BTreeSet<&str> = ob.materials.iter().map(String::as_str).collect();
        draw_calls += unique_mats.len().max(1) as u64;
        is_char |= !ob.arm_bones.is_empty();
        bones = bones.max(ob.arm_bones.iter().copied().max().unwrap_or(0));
        per.insert(
            ob.name.clone(),
            json!({
                "tris": ob.tris,
                "verts": ob.verts,
                "materials": unique_mats.len(),
                "modifiers": ob.modifiers,
                "uv_maps": ob.uv_maps,
                "shape_keys": ob.shape_keys,
            }),
        );
        total_tris += ob.tris;
        total_verts += ob.verts;
    }

    let mut tex = Vec::new();
    let mut vram_total = 0.0;
    for img in &facts.images {
        let v = vram_bytes(img.size, img.float);
        vram_total += v;
        tex.push((img.name.as_str(), img.size, round1(v / 2f64.powi(20))));
    }

    let tex_json: Vec<Value> = tex
        .iter()
        .map(|(n, size, mb)| json!({"name": n, "size": size, "mb": mb}))
        .collect();
    let mut rep = json!({
        "ok": true,
        "objects": per,
        "total_tris": total_tris,
        "total_verts": total_verts,
        "draw_calls_est": draw_calls,
        "unique_materials": mats.len(),
        "textures": tex_json,
        "texture_vram_mb_uncompressed": round1(vram_total / 2f64.powi(20)),
        "bones": bones,
        "kind": if is_char { "character" } else { "prop" },
    });

    if let Some(name) = budget_name {
        let b = budget(name).ok_or_else(|| anyhow::anyhow!("unknown budget {name}"))?;
        let lim = if is_char { b.char_tris } else { b.prop_tris };
        let mut over = Vec::new();
        if total_tris > lim {
            over.push(format!("tris {total_tris} > {lim}"));
        }
        if mats.len() > b.materials {
            over.push(format!(
                "materials {} > {} (merge/atlas)",
                mats.len(),
                b.materials
            ));
        }
        let big: Vec<String> = tex
            .iter()
            .filter(|(_, size, _)| size.iter().copied().max().unwrap_or(0) > b.tex)
            .map(|(n, _, _)| (*n).to_owned())
            .collect();
        if !big.is_empty() {
            over.push(format!("textures > {}px: {}", b.tex, list_repr(&big)));
        }
        if let Some(max_bones) = b.bones
            && bones > max_bones
        {
            over.push(format!("bones {bones} > {max_bones}"));
        }
        let limits = json!({
            "char_tris": b.char_tris,
            "prop_tris": b.prop_tris,
            "materials": b.materials,
            "tex": b.tex,
            "bones": b.bones,
        });
        rep["budget"] = json!({
            "name": name,
            "limits": limits,
            "pass": over.is_empty(),
            "over": over,
        });
    }
    Ok(rep)
}

/// `mesh-stats` entry: run the Blender program and build the report.
pub fn run(
    objects: &[String],
    budget_name: Option<&str>,
    blend: Option<&std::path::Path>,
) -> Result<Value> {
    let value = blender::execute(program(objects), blend)?;
    let facts: Facts = serde_json::from_value(value)?;
    report(&facts, budget_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(name: &str, tris: u64, mats: &[&str], arm: &[u64]) -> ObjectFacts {
        ObjectFacts {
            name: name.into(),
            tris,
            verts: tris / 2,
            materials: mats.iter().map(|m| (*m).to_owned()).collect(),
            modifiers: vec!["ARMATURE".into()],
            uv_maps: 1,
            shape_keys: 0,
            arm_bones: arm.to_vec(),
        }
    }

    #[test]
    fn character_over_mobile_budget_reports_tris_and_bones() -> anyhow::Result<()> {
        let facts = Facts {
            objects: vec![obj("Hero", 20000, &["skin"], &[80])],
            images: vec![],
        };
        let rep = report(&facts, Some("mobile"))?;
        assert_eq!(rep["kind"], "character");
        assert_eq!(rep["budget"]["pass"], false);
        assert_eq!(rep["budget"]["over"][0], "tris 20000 > 15000");
        assert_eq!(rep["budget"]["over"][1], "bones 80 > 75");
        Ok(())
    }

    #[test]
    fn oversize_texture_is_listed_by_name() -> anyhow::Result<()> {
        let facts = Facts {
            objects: vec![obj("Crate", 100, &["m"], &[])],
            images: vec![ImageFacts {
                name: "wood".into(),
                size: [2048, 2048],
                float: false,
            }],
        };
        let rep = report(&facts, Some("mobile"))?;
        assert_eq!(rep["budget"]["over"][0], "textures > 1024px: ['wood']");
        // 2048*2048*4*4/3 bytes = 21.33 MiB
        assert_eq!(rep["texture_vram_mb_uncompressed"], 21.3);
        Ok(())
    }

    #[test]
    fn materials_are_counted_unique_across_objects() -> anyhow::Result<()> {
        let facts = Facts {
            objects: vec![obj("A", 10, &["m1", "m2"], &[]), obj("B", 10, &["m2"], &[])],
            images: vec![],
        };
        let rep = report(&facts, None)?;
        assert_eq!(rep["unique_materials"], 2);
        assert_eq!(rep["draw_calls_est"], 3);
        assert!(rep.get("budget").is_none());
        Ok(())
    }
}
