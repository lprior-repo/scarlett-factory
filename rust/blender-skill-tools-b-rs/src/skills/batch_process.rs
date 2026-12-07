//! Port of `blender-pipeline-automation/scripts/batch_process.py`: over many files, either
//! inventory (`report`) or re-export (`convert`) inside one Blender process, or run any ported
//! subcommand once per `.blend` (`run`). Native code gathers files (folders, `**` globs, paths)
//! and parses options; Blender receives a literal file list and the import/export statements.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde_json::{Value, json};

use crate::blender;
use crate::helpers;
use crate::py::{
    Block, Expr, boolean, call, comp, dict, dstar, int, kw, list, name, none, pos, s, tuple,
};

/// Extensions Blender can import, grouped by the operator that reads them.
const IMPORTERS: &[(&[&str], &str)] = &[
    (&[".fbx"], "import_scene.fbx"),
    (&[".glb", ".gltf"], "import_scene.gltf"),
    (&[".obj"], "wm.obj_import"),
    (&[".stl"], "wm.stl_import"),
    (&[".ply"], "wm.ply_import"),
    (&[".abc"], "wm.alembic_import"),
    (&[".usd", ".usda", ".usdc", ".usdz"], "wm.usd_import"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Op {
    Report,
    Convert,
    #[value(name = "script")]
    Run,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Target {
    Glb,
    Fbx,
    Obj,
    Stl,
    Usd,
    Usdz,
    Blend,
}

impl Target {
    /// File extension (and name suffix) written for this target.
    fn ext(self) -> &'static str {
        match self {
            Target::Glb => "glb",
            Target::Fbx => "fbx",
            Target::Obj => "obj",
            Target::Stl => "stl",
            Target::Usd => "usd",
            Target::Usdz => "usdz",
            Target::Blend => "blend",
        }
    }
}

/// A `--set key=value` exporter option: booleans are recognised case-insensitively.
#[derive(Debug, Clone, PartialEq)]
pub enum SetVal {
    Bool(bool),
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Options {
    pub inputs: Vec<String>,
    pub op: Op,
    pub to: Target,
    pub out: Option<String>,
    pub set: Vec<String>,
    pub shard: Option<String>,
    /// Subcommand and its arguments for `Op::Run`; `--blend <file>` is appended per file.
    pub child: Vec<String>,
}

/// Parses `key=value` pairs; a value of `true`/`false` in any case becomes a boolean.
pub fn parse_set(items: &[String]) -> Result<Vec<(String, SetVal)>> {
    items
        .iter()
        .map(|item| {
            let (k, v) = item
                .split_once('=')
                .with_context(|| format!("--set expects key=value, got `{item}`"))?;
            let val = match v.to_ascii_lowercase().as_str() {
                "true" => SetVal::Bool(true),
                "false" => SetVal::Bool(false),
                _ => SetVal::Text(v.to_owned()),
            };
            Ok((k.to_owned(), val))
        })
        .collect()
}

/// Matches one path component against a `*`/`?` wildcard pattern.
fn wild_match(pat: &[char], text: &[char]) -> bool {
    match pat.split_first() {
        None => text.is_empty(),
        Some(('*', rest)) => (0..=text.len()).any(|i| wild_match(rest, &text[i..])),
        Some(('?', rest)) => !text.is_empty() && wild_match(rest, &text[1..]),
        Some((c, rest)) => text.first() == Some(c) && wild_match(rest, &text[1..]),
    }
}

/// Collects files matching `comps` under `base`; `**` matches zero or more directories.
fn glob_walk(base: &Path, comps: &[&str], out: &mut Vec<PathBuf>) {
    let Some((first, rest)) = comps.split_first() else {
        if base.is_file() {
            out.push(base.to_path_buf());
        }
        return;
    };
    match *first {
        "**" => {
            glob_walk(base, rest, out);
            if let Ok(entries) = fs::read_dir(base) {
                for e in entries.flatten() {
                    if e.path().is_dir() {
                        glob_walk(&e.path(), comps, out);
                    }
                }
            }
        }
        seg if !seg.contains(['*', '?']) => glob_walk(&base.join(seg), rest, out),
        seg => {
            let pat: Vec<char> = seg.chars().collect();
            if let Ok(entries) = fs::read_dir(base) {
                for e in entries.flatten() {
                    let fname: Vec<char> = e.file_name().to_string_lossy().chars().collect();
                    if wild_match(&pat, &fname) {
                        glob_walk(&e.path(), rest, out);
                    }
                }
            }
        }
    }
}

/// Recursively lists every file under `dir`.
fn walk_dir(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk_dir(&p, out);
            } else {
                out.push(p);
            }
        }
    }
}

fn is_supported(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    ext == ".blend"
        || IMPORTERS
            .iter()
            .any(|(exts, _)| exts.contains(&ext.as_str()))
}

/// Expands folders, `**`/`*` globs and plain paths into sorted, supported, unique files.
pub fn gather(inputs: &[String]) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for raw in inputs {
        let path = helpers::abspath(raw, None)?;
        if path.is_dir() {
            walk_dir(&path, &mut found);
        } else if raw.contains(['*', '?']) {
            let abs = path.to_string_lossy().into_owned();
            let comps: Vec<&str> = abs.split('/').filter(|c| !c.is_empty()).collect();
            let root = PathBuf::from("/");
            glob_walk(&root, &comps, &mut found);
        } else if path.is_file() {
            found.push(path);
        }
    }
    let set: BTreeSet<PathBuf> = found.into_iter().filter(|p| is_supported(p)).collect();
    Ok(set.into_iter().collect())
}

/// Keeps shard `i` of `n` (`--shard i/n`), taking every n-th file starting at i.
pub fn apply_shard(files: Vec<PathBuf>, shard: Option<&str>) -> Result<Vec<PathBuf>> {
    let Some(spec) = shard else {
        return Ok(files);
    };
    let (i, n) = spec
        .split_once('/')
        .with_context(|| format!("--shard expects i/n, got `{spec}`"))?;
    let (i, n): (usize, usize) = (i.parse()?, n.parse()?);
    if n == 0 {
        bail!("--shard count must be at least 1");
    }
    Ok(files.into_iter().skip(i).step_by(n).collect())
}

/// Exporter keyword arguments; the FBX target keeps its `add_leaf_bones=False` default.
fn exporter_kwargs(to: Target, set: &[(String, SetVal)]) -> Vec<(Expr, Expr)> {
    let mut items: Vec<(String, Expr)> = Vec::new();
    if to == Target::Fbx {
        items.push(("add_leaf_bones".to_owned(), boolean(false)));
    }
    for (k, v) in set {
        let val = match v {
            SetVal::Bool(b) => boolean(*b),
            SetVal::Text(t) => s(t),
        };
        items.retain(|(existing, _)| existing != k);
        items.push((k.clone(), val));
    }
    items.into_iter().map(|(k, v)| (s(&k), v)).collect()
}

fn export_call(to: Target, dst: Expr) -> Expr {
    match to {
        Target::Glb => call(
            "bpy.ops.export_scene.gltf",
            vec![
                kw("filepath", dst),
                kw("export_format", s("GLB")),
                dstar(name("exp_kw")),
            ],
        ),
        Target::Fbx => call(
            "bpy.ops.export_scene.fbx",
            vec![kw("filepath", dst), dstar(name("exp_kw"))],
        ),
        Target::Obj => call(
            "bpy.ops.wm.obj_export",
            vec![kw("filepath", dst), dstar(name("exp_kw"))],
        ),
        Target::Stl => call(
            "bpy.ops.wm.stl_export",
            vec![kw("filepath", dst), dstar(name("exp_kw"))],
        ),
        Target::Usd | Target::Usdz => call(
            "bpy.ops.wm.usd_export",
            vec![kw("filepath", dst), dstar(name("exp_kw"))],
        ),
        Target::Blend => call(
            "bpy.ops.wm.save_as_mainfile",
            vec![kw("filepath", dst), kw("copy", boolean(true))],
        ),
    }
}

/// `_import(path, ext)`: one guarded call per importer group, then return.
fn def_import(b: &mut Block) {
    b.def("_import", &["path", "ext"], |d| {
        for (exts, op) in IMPORTERS {
            let items = exts.iter().map(|e| s(e)).collect();
            d.if_(name("ext").is_in(tuple(items)), |t| {
                t.expr(call(
                    op_path(op).as_str(),
                    vec![kw("filepath", name("path"))],
                ));
                t.ret(none());
            });
        }
    });
}

/// Dotted `bpy.ops` path for an operator key such as `wm.obj_import`.
fn op_path(op: &str) -> String {
    format!("bpy.ops.{op}")
}

/// `_inventory()`: object kinds, triangle count, materials, images, missing image files, actions.
fn def_inventory(b: &mut Block) {
    b.def("_inventory", &[], |d| {
        d.set("dg", call("bpy.context.evaluated_depsgraph_get", vec![]));
        d.set("tris", int(0));
        d.set("mats", call("set", vec![]));
        d.set("kinds", dict(vec![]));
        d.for_(
            name("ob"),
            name("bpy").attr("context").attr("scene").attr("objects"),
            |f| {
                f.assign(
                    name("kinds").at(name("ob").attr("type")),
                    name("kinds")
                        .method("get", vec![pos(name("ob").attr("type")), pos(int(0))])
                        .add(int(1)),
                );
                f.if_(name("ob").attr("type").eq(s("MESH")), |m| {
                    m.set(
                        "eo",
                        name("ob").method("evaluated_get", vec![pos(name("dg"))]),
                    );
                    m.set("me", name("eo").method("to_mesh", vec![]));
                    m.expr(name("me").method("calc_loop_triangles", vec![]));
                    m.aug(
                        name("tris"),
                        "+",
                        call("len", vec![pos(name("me").attr("loop_triangles"))]),
                    );
                    m.expr(name("eo").method("to_mesh_clear", vec![]));
                    m.for_(name("slot"), name("ob").attr("material_slots"), |s_| {
                        s_.if_(name("slot").attr("material"), |a| {
                            a.expr(name("mats").method(
                                "add",
                                vec![pos(name("slot").attr("material").attr("name"))],
                            ));
                        });
                    });
                });
            },
        );
        d.set(
            "missing",
            comp(
                name("i").attr("name"),
                name("i"),
                name("bpy").attr("data").attr("images"),
                Some(
                    name("i")
                        .attr("source")
                        .eq(s("FILE"))
                        .and(name("i").attr("packed_file").not())
                        .and(
                            call(
                                "os.path.exists",
                                vec![pos(call(
                                    "bpy.path.abspath",
                                    vec![pos(name("i").attr("filepath"))],
                                ))],
                            )
                            .not(),
                        ),
                ),
            ),
        );
        d.ret(dict(vec![
            (s("objects"), name("kinds")),
            (s("tris"), name("tris")),
            (s("materials"), call("len", vec![pos(name("mats"))])),
            (
                s("images"),
                call("len", vec![pos(name("bpy").attr("data").attr("images"))]),
            ),
            (
                s("missing_images"),
                name("missing").slice(None, Some(int(10))),
            ),
            (
                s("actions"),
                call("len", vec![pos(name("bpy").attr("data").attr("actions"))]),
            ),
        ]));
    });
}

/// Builds the one-process Blender program for `report` and `convert`.
pub fn program(o: &Options, files: &[PathBuf], set: &[(String, SetVal)]) -> Block {
    let mut b = Block::new();
    b.import("os");
    b.import("time");
    b.import("bpy");
    b.comment("Generated at runtime by blender-tools-b; not a stored source file.");
    def_import(&mut b);
    if o.op == Op::Report {
        def_inventory(&mut b);
    }
    if o.op == Op::Convert {
        let items = exporter_kwargs(o.to, set);
        b.set("exp_kw", dict(items));
    }
    let literal: Vec<Expr> = files.iter().map(|p| s(&p.to_string_lossy())).collect();
    b.set("_files", list(literal));
    b.set("_results", list(vec![]));
    b.for_(name("_f"), name("_files"), |l| {
        l.set("_rec", dict(vec![(s("file"), name("_f"))]));
        l.set("_t", call("time.time", vec![]));
        l.try_(
            "_e",
            |t| {
                t.set(
                    "_ext",
                    call("os.path.splitext", vec![pos(name("_f"))])
                        .at(int(1))
                        .method("lower", vec![]),
                );
                t.if_else(
                    name("_ext").eq(s(".blend")),
                    |bl| {
                        bl.expr(call(
                            "bpy.ops.wm.open_mainfile",
                            vec![kw("filepath", name("_f")), kw("load_ui", boolean(false))],
                        ));
                    },
                    |fb| {
                        fb.expr(call(
                            "bpy.ops.wm.read_factory_settings",
                            vec![kw("use_empty", boolean(true))],
                        ));
                        fb.expr(call("_import", vec![pos(name("_f")), pos(name("_ext"))]));
                    },
                );
                if o.op == Op::Report {
                    t.expr(name("_rec").method("update", vec![pos(call("_inventory", vec![]))]));
                } else {
                    let stem = call(
                        "os.path.splitext",
                        vec![pos(call("os.path.basename", vec![pos(name("_f"))]))],
                    )
                    .at(int(0));
                    t.set("_name", stem.add(s(&format!(".{}", o.to.ext()))));
                    let out_dir = match &o.out {
                        Some(dir) => s(dir),
                        None => call("os.path.dirname", vec![pos(name("_f"))]),
                    };
                    t.set(
                        "_dst",
                        call("os.path.join", vec![pos(out_dir), pos(name("_name"))]),
                    );
                    t.set("_res", export_call(o.to, name("_dst")));
                    t.expr(
                        name("_rec").method(
                            "update",
                            vec![
                                kw("out", name("_dst")),
                                kw(
                                    "ok",
                                    name("_res")
                                        .eq(call("set", vec![pos(list(vec![s("FINISHED")]))]))
                                        .and(call("os.path.exists", vec![pos(name("_dst"))])),
                                ),
                            ],
                        ),
                    );
                }
                t.expr(name("_rec").method("setdefault", vec![pos(s("ok")), pos(boolean(true))]));
            },
            |h| {
                h.expr(name("_rec").method(
                    "update",
                    vec![
                    kw("ok", boolean(false)),
                    kw(
                        "error",
                        call("type", vec![pos(name("_e"))])
                            .attr("__name__")
                            .add(s(": "))
                            .add(call("str", vec![pos(name("_e"))])),
                    ),
                ],
                ));
            },
        );
        l.assign(
            name("_rec").at(s("sec")),
            call(
                "round",
                vec![pos(call("time.time", vec![]).sub(name("_t"))), pos(int(2))],
            ),
        );
        l.expr(name("_results").method("append", vec![pos(name("_rec"))]));
    });
    b.set(
        "_ok",
        call(
            "all",
            vec![pos(comp(
                name("r").method("get", vec![pos(s("ok"))]),
                name("r"),
                name("_results"),
                None,
            ))],
        ),
    );
    b.expr(call(
        "_emit",
        vec![pos(dict(vec![
            (s("ok"), name("_ok")),
            (
                s("op"),
                s(match o.op {
                    Op::Convert => "convert",
                    _ => "report",
                }),
            ),
            (s("files"), call("len", vec![pos(name("_files"))])),
            (
                s("failed"),
                comp(
                    name("r").attr("file"),
                    name("r"),
                    name("_results"),
                    Some(name("r").method("get", vec![pos(s("ok"))]).not()),
                ),
            ),
            (s("results"), name("_results")),
        ]))],
    ));
    b
}

/// Runs the batch. `report` and `convert` share one Blender process; `run` launches this binary
/// once per `.blend` input (each child is a full Blender run) and streams one JSON line per file.
pub fn run(o: &Options) -> Result<Value> {
    let set = parse_set(&o.set)?;
    let files = apply_shard(gather(&o.inputs)?, o.shard.as_deref())?;
    match o.op {
        Op::Report | Op::Convert => {
            if let Some(out) = &o.out {
                fs::create_dir_all(out).with_context(|| format!("creating {out}"))?;
            }
            blender::execute(program(o, &files, &set), None)
        }
        Op::Run => run_children(o, &files),
    }
}

/// `.blend` extension check, case-insensitive (`.BLEND` and `.Blend` are valid inputs).
fn is_blend(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("blend"))
}

/// `--op run`: each `.blend` is passed as `--blend <file>` to this binary's `child` subcommand.
fn run_children(o: &Options, files: &[PathBuf]) -> Result<Value> {
    if o.child.is_empty() {
        bail!("--op run needs a subcommand after `--`, e.g. `-- scene-audit`");
    }
    if let Some(bad) = files.iter().find(|f| !is_blend(f)) {
        bail!(
            "--op run takes .blend inputs; convert {} first",
            bad.display()
        );
    }
    let exe = std::env::current_exe().context("locating blender-tools-b")?;
    let started = std::time::Instant::now();
    let mut results = Vec::with_capacity(files.len());
    for f in files {
        let t = std::time::Instant::now();
        let out = Command::new(&exe)
            .args(&o.child)
            .arg("--blend")
            .arg(f)
            .output()
            .with_context(|| format!("launching child for {}", f.display()))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut rec = match stdout.lines().rev().find(|l| l.starts_with('{')) {
            Some(line) => serde_json::from_str::<Value>(line).context("parsing child JSON")?,
            None => {
                json!({"ok": false, "error": format!("no result (exit {:?})", out.status.code())})
            }
        };
        let obj = rec
            .as_object_mut()
            .context("child result is not an object")?;
        obj.insert("file".to_owned(), json!(f.to_string_lossy()));
        obj.insert(
            "sec".to_owned(),
            json!((t.elapsed().as_secs_f64() * 100.0).round() / 100.0),
        );
        println!("{rec}");
        results.push(rec);
    }
    let failed: Vec<String> = results
        .iter()
        .filter(|r| r.get("ok") != Some(&Value::Bool(true)))
        .filter_map(|r| r.get("file").and_then(Value::as_str).map(str::to_owned))
        .collect();
    Ok(json!({
        "ok": failed.is_empty(),
        "op": "run",
        "files": files.len(),
        "failed": failed,
        "sec": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        "results": "streamed",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matches_star_and_question() {
        let m = |p: &str, t: &str| {
            wild_match(
                &p.chars().collect::<Vec<_>>(),
                &t.chars().collect::<Vec<_>>(),
            )
        };
        assert!(m("*.fbx", "rock.fbx"));
        assert!(m("a?c", "abc"));
        assert!(!m("a?c", "ac"));
        assert!(!m("*.fbx", "rock.FBX"));
    }

    #[test]
    fn set_values_are_booleans_case_insensitively() {
        let parsed = parse_set(&["a=TRUE".into(), "b=False".into(), "c=x=y".into()]).unwrap();
        assert_eq!(parsed[0], ("a".into(), SetVal::Bool(true)));
        assert_eq!(parsed[1], ("b".into(), SetVal::Bool(false)));
        assert_eq!(parsed[2], ("c".into(), SetVal::Text("x=y".into())));
        assert!(parse_set(&["novalue".into()]).is_err());
    }

    #[test]
    fn blend_extension_is_matched_case_insensitively() {
        assert!(is_blend(Path::new("scene.blend")));
        assert!(is_blend(Path::new("scene.BLEND")));
        assert!(is_blend(Path::new("scene.Blend")));
        assert!(!is_blend(Path::new("scene.fbx")));
        assert!(!is_blend(Path::new("scene")));
    }

    #[test]
    fn shard_takes_every_nth_file_from_offset() {
        let files: Vec<PathBuf> = (0..5).map(|i| PathBuf::from(i.to_string())).collect();
        let got = apply_shard(files, Some("1/2")).unwrap();
        assert_eq!(got, vec![PathBuf::from("1"), PathBuf::from("3")]);
    }
}
