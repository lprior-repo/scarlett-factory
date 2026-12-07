//! LOD chain generator: `<name>_LOD1..N` via Decimate, after an optional merge-by-distance cleanup.
//! The Blender program is emitted at runtime. The ratio list and flags are baked into it when the
//! program is built, so the LOD loop is unrolled in Rust rather than emitted as a Python loop.

use std::path::Path;

use anyhow::Result;
use serde_json::{Value, json};

use crate::blender;
use crate::helpers;
use crate::py::{Block, boolean, call, dict, float, kw, list, name, pos, s};

/// Default decimation ratios: triangles halve per level.
pub const DEFAULT_RATIOS: [f64; 3] = [0.5, 0.25, 0.125];

/// Vertex-merge distance used by the cleanup pass (Blender units).
const CLEANUP_DIST: f64 = 1e-4;

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub objects: Vec<String>,
    /// Empty means [`DEFAULT_RATIOS`].
    pub ratios: Vec<f64>,
    pub symmetry: bool,
    pub cleanup: bool,
    pub rename: bool,
    pub collection: Option<String>,
    pub save: Option<String>,
}

impl Options {
    fn ratios(&self) -> Vec<f64> {
        if self.ratios.is_empty() {
            DEFAULT_RATIOS.to_vec()
        } else {
            self.ratios.clone()
        }
    }
}

/// `_cleanup(ob)`: merge by distance, dissolve degenerate, delete loose. Returns removed vert count.
fn def_cleanup(b: &mut Block) {
    b.def("_cleanup", &["ob"], |d| {
        d.set("_bm", name("bmesh").attr("new").call0());
        d.expr(name("_bm").method("from_mesh", vec![pos(name("ob").attr("data"))]));
        d.set("_n0", call("len", vec![pos(name("_bm").attr("verts"))]));
        d.expr(name("bmesh").attr("ops").method(
            "remove_doubles",
            vec![
                pos(name("_bm")),
                kw("verts", name("_bm").attr("verts").slice(None, None)),
                kw("dist", float(CLEANUP_DIST)),
            ],
        ));
        d.expr(name("bmesh").attr("ops").method(
            "dissolve_degenerate",
            vec![
                pos(name("_bm")),
                kw("edges", name("_bm").attr("edges").slice(None, None)),
                kw("dist", float(CLEANUP_DIST)),
            ],
        ));
        d.set(
            "_loose",
            crate::py::comp(
                name("v"),
                name("v"),
                name("_bm").attr("verts"),
                Some(name("v").attr("link_faces").not()),
            ),
        );
        d.expr(name("bmesh").attr("ops").method(
            "delete",
            vec![
                pos(name("_bm")),
                kw("geom", name("_loose")),
                kw("context", s("VERTS")),
            ],
        ));
        d.expr(name("_bm").method("to_mesh", vec![pos(name("ob").attr("data"))]));
        d.expr(name("_bm").method("free", vec![]));
        d.ret(name("_n0").bin(
            "-",
            call("len", vec![pos(name("ob").attr("data").attr("vertices"))]),
        ));
    });
}

/// Blender program. Emits `{"lods": {<object>: {"LOD0": tris, "LOD1": tris, ...}}}`.
pub fn program(o: &Options) -> Block {
    let ratios = o.ratios();
    let mut b = Block::new();
    if o.cleanup {
        b.import("bmesh");
    }
    helpers::def_mesh_tris(&mut b);
    if o.cleanup {
        def_cleanup(&mut b);
    }
    helpers::object_mode(&mut b);
    helpers::select_objects(&mut b, "_srcs", &o.objects, &["MESH"]);
    b.set("_out", dict(vec![]));
    b.for_(name("_src"), name("_srcs"), |f| {
        f.set(
            "_base",
            name("_src")
                .attr("name")
                .method("split", vec![pos(s("_LOD"))])
                .at(crate::py::int(0)),
        );
        f.set("_rec", dict(vec![]));
        if o.cleanup {
            f.assign(
                name("_rec").at(s("cleanup_removed_verts")),
                call("_cleanup", vec![pos(name("_src"))]),
            );
        }
        if o.rename {
            f.if_(
                name("_src")
                    .attr("name")
                    .method("endswith", vec![pos(s("_LOD0"))])
                    .not(),
                |t| {
                    t.assign(name("_src").attr("name"), name("_base").add(s("_LOD0")));
                },
            );
        }
        let collections = name("bpy").attr("data").attr("collections");
        let scene_children = name("bpy")
            .attr("context")
            .attr("scene")
            .attr("collection")
            .attr("children");
        let link_targets = match &o.collection {
            Some(col) => {
                f.set(
                    "_col",
                    collections
                        .clone()
                        .method("get", vec![pos(s(col))])
                        .or(collections.method("new", vec![pos(s(col))])),
                );
                f.if_(
                    name("_col")
                        .attr("name")
                        .is_in(scene_children.clone())
                        .not(),
                    |t| {
                        t.expr(scene_children.method("link", vec![pos(name("_col"))]));
                    },
                );
                list(vec![name("_col")])
            }
            None => name("_src").attr("users_collection"),
        };
        f.assign(
            name("_rec").at(s("LOD0")),
            call("_mesh_tris", vec![pos(name("_src")), pos(boolean(true))]),
        );
        for (idx, ratio) in ratios.iter().enumerate() {
            let i = idx + 1;
            let lname = format!("_LOD{i}");
            let objects = name("bpy").attr("data").attr("objects");
            f.set("_lname", name("_base").add(s(&lname)));
            f.set(
                "_old",
                objects.clone().method("get", vec![pos(name("_lname"))]),
            );
            f.if_(name("_old"), |t| {
                t.expr(objects.method("remove", vec![pos(name("_old"))]));
            });
            f.set("_lod", name("_src").method("copy", vec![]));
            f.assign(
                name("_lod").attr("data"),
                name("_src").attr("data").method("copy", vec![]),
            );
            f.assign(name("_lod").attr("name"), name("_lname"));
            f.assign(name("_lod").attr("data").attr("name"), name("_lname"));
            f.for_(name("_c"), link_targets.clone(), |t| {
                t.expr(
                    name("_c")
                        .attr("objects")
                        .method("link", vec![pos(name("_lod"))]),
                );
            });
            f.set(
                "_dg",
                name("bpy")
                    .attr("context")
                    .method("evaluated_depsgraph_get", vec![]),
            );
            f.set(
                "_me",
                name("bpy").attr("data").attr("meshes").method(
                    "new_from_object",
                    vec![pos(
                        name("_src").method("evaluated_get", vec![pos(name("_dg"))])
                    )],
                ),
            );
            f.set("_old_me", name("_lod").attr("data"));
            f.assign(name("_lod").attr("data"), name("_me"));
            f.expr(
                name("bpy")
                    .attr("data")
                    .attr("meshes")
                    .method("remove", vec![pos(name("_old_me"))]),
            );
            f.assign(name("_me").attr("name"), name("_lname"));
            f.expr(name("_lod").attr("modifiers").method("clear", vec![]));
            f.set(
                "_d",
                name("_lod")
                    .attr("modifiers")
                    .method("new", vec![pos(s("Decimate")), pos(s("DECIMATE"))]),
            );
            f.assign(name("_d").attr("decimate_type"), s("COLLAPSE"));
            f.assign(name("_d").attr("ratio"), float(*ratio));
            f.assign(name("_d").attr("use_symmetry"), boolean(o.symmetry));
            f.assign(name("_d").attr("use_collapse_triangulate"), boolean(true));
            let ctx = name("bpy").attr("context").method(
                "temp_override",
                vec![
                    kw("object", name("_lod")),
                    kw("active_object", name("_lod")),
                    kw("selected_objects", list(vec![name("_lod")])),
                    kw("selected_editable_objects", list(vec![name("_lod")])),
                ],
            );
            f.with_(ctx, None, |t| {
                t.expr(name("bpy").attr("ops").attr("object").method(
                    "modifier_apply",
                    vec![kw("modifier", name("_d").attr("name"))],
                ));
            });
            f.expr(name("_lod").method("hide_set", vec![pos(boolean(true))]));
            f.assign(name("_lod").attr("hide_render"), boolean(true));
            f.assign(
                name("_rec").at(s(&format!("LOD{i}"))),
                call("_mesh_tris", vec![pos(name("_lod")), pos(boolean(false))]),
            );
        }
        f.assign(name("_out").at(name("_src").attr("name")), name("_rec"));
    });
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
    }
    b.push(blender::emit_result(vec![("lods", name("_out"))]));
    b
}

/// Runs the LOD program and assembles the result, including the optional saved path.
pub fn run(opts: &Options, blend: Option<&Path>) -> Result<Value> {
    let facts = blender::execute(program(opts), blend)?;
    let mut out = json!({
        "ok": true,
        "lods": facts["lods"],
        "screen_size_hint": {"LOD1": 0.5, "LOD2": 0.25, "LOD3": 0.125},
        "note": "check each LOD silhouette (look/review_shots) and UV seams; LOD3+ may need a billboard/imposter",
    });
    if let Some(path) = &opts.save {
        out["saved"] = json!(path);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    #[test]
    fn empty_ratios_fall_back_to_halving_chain() {
        let plain = Options::default();
        assert_eq!(plain.ratios(), vec![0.5, 0.25, 0.125]);
        let custom = Options {
            ratios: vec![0.3],
            ..Options::default()
        };
        assert_eq!(custom.ratios(), vec![0.3]);
    }

    #[test]
    fn cleanup_and_rename_are_baked_only_when_requested() {
        let plain = render(&program(&Options {
            objects: vec!["SM_Crate".into()],
            ..Options::default()
        }));
        assert!(!plain.contains("remove_doubles"));
        assert!(!plain.contains("def _cleanup"));
        assert!(!plain.contains("_LOD0'"));

        let full = render(&program(&Options {
            cleanup: true,
            rename: true,
            symmetry: true,
            ..Options::default()
        }));
        assert!(full.contains("def _cleanup(ob):"));
        assert!(full.contains("remove_doubles"));
        assert!(full.contains("use_symmetry = True"));
        assert!(full.contains("'_LOD0'"));
    }

    #[test]
    fn collection_is_created_and_linked_when_given() {
        let src = render(&program(&Options {
            collection: Some("LODs".into()),
            ..Options::default()
        }));
        assert!(src.contains(
            "_col = (bpy.data.collections.get('LODs') or bpy.data.collections.new('LODs'))"
        ));
        assert!(src.contains("not (_col.name in bpy.context.scene.collection.children)"));
        assert!(!src.contains("users_collection"));
    }
}
