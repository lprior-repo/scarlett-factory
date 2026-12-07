//! Port of `blender-export-pipelines/scripts/export_asset.py`.
//!
//! Blender is asked for two things only: scene facts (one read-only program) and the exporter
//! calls (one program). Presets, selection, warnings, output paths, batch grouping, `--set`
//! coercion and GLB parsing are decided in Rust.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::blender;
use crate::py::{self, Arg, Block, Expr, boolean, call, kw, name, none, pos, s, ternary, tuple};
use crate::pyrepr::list_repr;

const MESH_LIKE: &[&str] = &["MESH", "ARMATURE", "EMPTY"];
const COLLECTION_TYPES: &[&str] = &["MESH", "ARMATURE", "EMPTY", "CURVE"];
const USD_EXTS: &[&str] = &[".usd", ".usda", ".usdc", ".usdz"];

/// Engine presets, named as in the Python CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum Preset {
    Roblox,
    RobloxGltf,
    Unity,
    UnitySkeletal,
    Unreal,
    UnrealSkeletal,
    Godot,
    Web,
    Gltf,
    Usd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Fbx,
    Gltf,
    Usd,
}

impl Fmt {
    fn ext(self) -> &'static str {
        match self {
            Fmt::Fbx => ".fbx",
            Fmt::Gltf => ".glb",
            Fmt::Usd => ".usdz",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Fmt::Fbx => "fbx",
            Fmt::Gltf => "gltf",
            Fmt::Usd => "usd",
        }
    }

    /// Blender exporter operator for this format.
    fn op(self) -> Expr {
        match self {
            Fmt::Fbx => name("bpy").attr("ops").attr("export_scene").attr("fbx"),
            Fmt::Gltf => name("bpy").attr("ops").attr("export_scene").attr("gltf"),
            Fmt::Usd => name("bpy").attr("ops").attr("wm").attr("usd_export"),
        }
    }
}

/// One exporter keyword value. Covers the Python literal types the presets use.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Str(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    StrSet(Vec<String>),
}

impl Val {
    fn expr(&self) -> Expr {
        match self {
            Val::Str(v) => s(v),
            Val::Bool(b) => boolean(*b),
            Val::Int(i) => py::int(*i),
            Val::Float(f) => py::float(*f),
            Val::StrSet(items) => call(
                "set",
                vec![pos(py::list(items.iter().map(|i| s(i)).collect()))],
            ),
        }
    }

    /// Python truthiness.
    fn truthy(&self) -> bool {
        match self {
            Val::Str(v) => !v.is_empty(),
            Val::Bool(b) => *b,
            Val::Int(i) => *i != 0,
            Val::Float(f) => *f != 0.0,
            Val::StrSet(v) => !v.is_empty(),
        }
    }
}

/// Exporter keywords in insertion order (a Python dict).
pub type Kwargs = Vec<(String, Val)>;

fn st(v: &str) -> Val {
    Val::Str(v.to_owned())
}

fn put(kwargs: &mut Kwargs, key: &str, val: Val) {
    match kwargs.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = val,
        None => kwargs.push((key.to_owned(), val)),
    }
}

fn get<'a>(kwargs: &'a Kwargs, key: &str) -> Option<&'a Val> {
    kwargs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn truthy(kwargs: &Kwargs, key: &str) -> bool {
    get(kwargs, key).is_some_and(Val::truthy)
}

fn kv(pairs: Vec<(&str, Val)>) -> Kwargs {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

fn fbx_base() -> Kwargs {
    kv(vec![
        ("use_selection", Val::Bool(true)),
        (
            "object_types",
            Val::StrSet(vec!["MESH".into(), "ARMATURE".into(), "EMPTY".into()]),
        ),
        ("use_mesh_modifiers", Val::Bool(true)),
        ("mesh_smooth_type", st("FACE")),
        ("add_leaf_bones", Val::Bool(false)),
        ("use_armature_deform_only", Val::Bool(true)),
        ("armature_nodetype", st("NULL")),
        ("use_triangles", Val::Bool(true)),
        ("use_tspace", Val::Bool(true)),
        ("use_custom_props", Val::Bool(false)),
        ("bake_anim", Val::Bool(true)),
        ("bake_anim_use_all_actions", Val::Bool(false)),
        ("bake_anim_use_nla_strips", Val::Bool(false)),
        ("bake_anim_force_startend_keying", Val::Bool(true)),
        ("bake_anim_simplify_factor", Val::Float(0.0)),
        ("path_mode", st("AUTO")),
    ])
}

fn gltf_base() -> Kwargs {
    kv(vec![
        ("use_selection", Val::Bool(true)),
        ("export_format", st("GLB")),
        ("export_yup", Val::Bool(true)),
        ("export_apply", Val::Bool(true)),
        ("export_texcoords", Val::Bool(true)),
        ("export_normals", Val::Bool(true)),
        ("export_tangents", Val::Bool(false)),
        ("export_materials", st("EXPORT")),
        ("export_image_format", st("AUTO")),
        ("export_animations", Val::Bool(true)),
        ("export_animation_mode", st("ACTIONS")),
        ("export_skins", Val::Bool(true)),
        ("export_morph", Val::Bool(true)),
        ("export_influence_nb", Val::Int(4)),
        ("export_def_bones", Val::Bool(true)),
        ("export_leaf_bone", Val::Bool(false)),
        ("export_extras", Val::Bool(false)),
        ("export_cameras", Val::Bool(false)),
        ("export_lights", Val::Bool(false)),
    ])
}

/// Format and starting keywords for a preset, as the Python `PRESETS` table defines them.
pub fn preset(p: Preset) -> (Fmt, Kwargs) {
    let (fmt, extra) = match p {
        Preset::Roblox => (
            Fmt::Fbx,
            kv(vec![
                ("apply_scale_options", st("FBX_SCALE_UNITS")),
                ("path_mode", st("COPY")),
                ("embed_textures", Val::Bool(true)),
                ("use_tspace", Val::Bool(false)),
            ]),
        ),
        Preset::RobloxGltf => (Fmt::Gltf, kv(vec![("export_influence_nb", Val::Int(4))])),
        Preset::Unity => (
            Fmt::Fbx,
            kv(vec![
                ("apply_scale_options", st("FBX_SCALE_ALL")),
                ("bake_space_transform", Val::Bool(true)),
                ("axis_forward", st("-Z")),
                ("axis_up", st("Y")),
            ]),
        ),
        Preset::UnitySkeletal => (
            Fmt::Fbx,
            kv(vec![
                ("apply_scale_options", st("FBX_SCALE_ALL")),
                ("bake_space_transform", Val::Bool(false)),
                ("axis_forward", st("-Z")),
                ("axis_up", st("Y")),
            ]),
        ),
        Preset::Unreal => (
            Fmt::Fbx,
            kv(vec![
                ("apply_scale_options", st("FBX_SCALE_UNITS")),
                ("axis_forward", st("-Z")),
                ("axis_up", st("Y")),
            ]),
        ),
        Preset::UnrealSkeletal => (
            Fmt::Fbx,
            kv(vec![
                ("apply_scale_options", st("FBX_SCALE_UNITS")),
                ("axis_forward", st("-Z")),
                ("axis_up", st("Y")),
                ("primary_bone_axis", st("Y")),
                ("secondary_bone_axis", st("X")),
            ]),
        ),
        Preset::Godot => (Fmt::Gltf, kv(vec![("export_extras", Val::Bool(true))])),
        Preset::Web => (
            Fmt::Gltf,
            kv(vec![
                ("export_image_format", st("WEBP")),
                ("export_image_quality", Val::Int(85)),
                ("export_meshopt_compression_enable", Val::Bool(true)),
            ]),
        ),
        Preset::Gltf => (Fmt::Gltf, Vec::new()),
        Preset::Usd => (
            Fmt::Usd,
            kv(vec![
                ("selected_objects_only", Val::Bool(true)),
                ("export_materials", Val::Bool(true)),
                ("generate_preview_surface", Val::Bool(true)),
                ("export_armatures", Val::Bool(true)),
                ("only_deform_bones", Val::Bool(true)),
                ("export_shapekeys", Val::Bool(true)),
                ("export_textures_mode", st("NEW")),
                ("relative_paths", Val::Bool(true)),
                ("convert_orientation", Val::Bool(false)),
            ]),
        ),
    };
    let mut kwargs = match fmt {
        Fmt::Fbx => fbx_base(),
        Fmt::Gltf => gltf_base(),
        Fmt::Usd => Vec::new(),
    };
    for (k, v) in extra {
        put(&mut kwargs, &k, v);
    }
    (fmt, kwargs)
}

/// Python `_coerce`: int, then float, then the bool words, else the string as given.
pub fn coerce(v: &str) -> Val {
    if let Ok(i) = v.parse::<i64>() {
        return Val::Int(i);
    }
    if let Ok(f) = v.parse::<f64>() {
        return Val::Float(f);
    }
    match v.to_ascii_lowercase().as_str() {
        "true" => Val::Bool(true),
        "false" => Val::Bool(false),
        _ => Val::Str(v.to_owned()),
    }
}

/// Scene facts reported by Blender's read-only inspection program.
#[derive(Deserialize, Debug)]
pub struct Inspect {
    pub filepath: String,
    pub objects: Vec<ObjRec>,
    pub scene_order: Vec<String>,
    pub collections: BTreeMap<String, Vec<String>>,
    pub actions: Vec<ActionRec>,
}

#[derive(Deserialize, Debug)]
pub struct ObjRec {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub parent: Option<String>,
    pub scale: Vec<f64>,
    pub has_ngon: bool,
    pub children_recursive: Vec<String>,
    pub selected: bool,
    pub visible: bool,
}

#[derive(Deserialize, Debug)]
pub struct ActionRec {
    pub name: String,
    pub users: Vec<String>,
}

impl Inspect {
    fn obj(&self, name: &str) -> Result<&ObjRec> {
        self.objects
            .iter()
            .find(|o| o.name == name)
            .ok_or_else(|| anyhow!("KeyError: '{name}'"))
    }

    fn kind_in(&self, name: &str, types: &[&str]) -> Result<bool> {
        Ok(types.contains(&self.obj(name)?.kind.as_str()))
    }

    /// `_bpyx.objects(names, types=MESH_LIKE)`: named objects (any type), else the selected
    /// mesh-like objects of the scene, else the visible ones.
    fn select_objects(&self, names: &[String]) -> Result<Vec<String>> {
        if !names.is_empty() {
            let missing: Vec<String> = names
                .iter()
                .filter(|n| !self.objects.iter().any(|o| &o.name == *n))
                .map(|n| format!("'{n}'"))
                .collect();
            if !missing.is_empty() {
                bail!("KeyError: objects not found: [{}]", missing.join(", "));
            }
            return Ok(names.to_vec());
        }
        let mut pool = Vec::new();
        for n in &self.scene_order {
            if self.kind_in(n, MESH_LIKE)? {
                pool.push(self.obj(n)?);
            }
        }
        let selected: Vec<String> = pool
            .iter()
            .filter(|o| o.selected)
            .map(|o| o.name.clone())
            .collect();
        if !selected.is_empty() {
            return Ok(selected);
        }
        Ok(pool
            .iter()
            .filter(|o| o.visible)
            .map(|o| o.name.clone())
            .collect())
    }

    /// Python `_gather`: the collection's exportable members, or the named objects with their
    /// mesh-like descendants and armature parents.
    pub fn gather(&self, names: &[String], collection: Option<&str>) -> Result<Vec<String>> {
        if let Some(col) = collection {
            let members = self
                .collections
                .get(col)
                .ok_or_else(|| anyhow!("KeyError: '{col}'"))?;
            let mut out = Vec::new();
            for m in members {
                if self.kind_in(m, COLLECTION_TYPES)? {
                    out.push(m.clone());
                }
            }
            return Ok(dedupe(out));
        }
        let mut out = Vec::new();
        for o in self.select_objects(names)? {
            let rec = self.obj(&o)?;
            out.push(o.clone());
            for c in &rec.children_recursive {
                if self.kind_in(c, MESH_LIKE)? {
                    out.push(c.clone());
                }
            }
            if let Some(p) = &rec.parent
                && self.obj(p)?.kind == "ARMATURE"
            {
                out.push(p.clone());
            }
        }
        Ok(dedupe(out))
    }
}

fn dedupe(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|i| seen.insert(i.clone()))
        .collect()
}

/// Python tuple repr of a rounded float vector, as the warnings print it.
fn tuple_repr(values: &[f64]) -> String {
    let parts: Vec<String> = values
        .iter()
        .map(|v| format!("{:?}", (v * 1000.0).round() / 1000.0))
        .collect();
    format!("({})", parts.join(", "))
}

/// Warnings, in the order the Python script emits them. May set `export_anim_single_armature`.
pub fn warnings(
    inspect: &Inspect,
    fmt: Fmt,
    kwargs: &mut Kwargs,
    obs: &[String],
) -> Result<Vec<String>> {
    let mut warn = Vec::new();
    for o in obs {
        let rec = inspect.obj(o)?;
        if rec.kind == "MESH" && rec.scale.iter().any(|s| (s - 1.0).abs() > 1e-4) {
            warn.push(format!(
                "{}: unapplied scale {}",
                rec.name,
                tuple_repr(&rec.scale)
            ));
        }
    }
    for o in obs {
        let rec = inspect.obj(o)?;
        if rec.kind == "MESH"
            && fmt == Fmt::Fbx
            && truthy(kwargs, "use_tspace")
            && !truthy(kwargs, "use_triangles")
            && rec.has_ngon
        {
            warn.push(format!(
                "{}: n-gons present; tangents need tris/quads",
                rec.name
            ));
        }
    }
    // glTF single-armature mode adds every armature action in the file, even ones driving other
    // rigs. Turn it off and report the foreign actions.
    if fmt == Fmt::Gltf
        && truthy(kwargs, "export_animations")
        && get(kwargs, "export_anim_single_armature").is_none()
    {
        let names: HashSet<&str> = obs.iter().map(String::as_str).collect();
        let foreign: Vec<String> = inspect
            .actions
            .iter()
            .filter(|a| !a.users.is_empty() && !a.users.iter().any(|u| names.contains(u.as_str())))
            .map(|a| a.name.clone())
            .collect();
        if !foreign.is_empty() {
            put(kwargs, "export_anim_single_armature", Val::Bool(false));
            let shown: Vec<String> = foreign.into_iter().take(10).collect();
            warn.push(format!(
                "skipped actions that animate non-exported objects: {}; only the exported objects' active action + NLA strips are exported (bake_action adds strips)",
                list_repr(&shown)
            ));
        }
    }
    Ok(warn)
}

/// `bpy.path.abspath`: `//` is relative to the .blend's folder.
fn abspath(p: &str, folder: &Path) -> PathBuf {
    match p.strip_prefix("//") {
        Some(rest) => folder.join(rest),
        None => PathBuf::from(p),
    }
}

/// Folder of the open .blend, or the working directory when the file is unsaved.
fn blend_folder(filepath: &str) -> PathBuf {
    Path::new(filepath)
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(
            || std::env::current_dir().unwrap_or_default(),
            Path::to_path_buf,
        )
}

/// Output path for the whole selection (or the batch folder when `out` is empty).
pub fn output_path(out: &str, fmt: Fmt, first_obj: &str, folder: &Path) -> String {
    if out.is_empty() {
        return folder
            .join("export")
            .join(format!("{first_obj}{}", fmt.ext()))
            .to_string_lossy()
            .into_owned();
    }
    let mut path = abspath(out, folder).to_string_lossy().into_owned();
    if fmt == Fmt::Usd && !USD_EXTS.iter().any(|e| path.ends_with(e)) {
        path.push_str(".usdz");
    }
    path
}

/// One exporter invocation: the objects selected for it and the file it writes.
#[derive(Debug, PartialEq)]
pub struct Job {
    pub path: PathBuf,
    pub members: Vec<String>,
    /// Root whose location is zeroed for the export (batch mode only).
    pub root: Option<String>,
}

/// Python batch mode: one file per top-level object of the selection, in the output's folder.
pub fn batch_jobs(inspect: &Inspect, obs: &[String], out: &str, fmt: Fmt) -> Result<Vec<Job>> {
    let dir = Path::new(out)
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let mut jobs = Vec::new();
    for o in obs {
        let rec = inspect.obj(o)?;
        let is_root = rec.parent.as_ref().is_none_or(|p| !obs.contains(p));
        if !is_root {
            continue;
        }
        let mut members = vec![o.clone()];
        members.extend(
            rec.children_recursive
                .iter()
                .filter(|c| obs.contains(c))
                .cloned(),
        );
        jobs.push(Job {
            path: dir.join(format!("{o}{}", fmt.ext())),
            members,
            root: Some(o.clone()),
        });
    }
    Ok(jobs)
}

/// Summary of a binary glTF, read from its JSON chunk (no import needed).
pub fn glb_summary(bytes: &[u8]) -> Result<Value> {
    if bytes.get(0..4) != Some(b"glTF") {
        return Ok(json!({"error": "not a GLB"}));
    }
    let clen_bytes: [u8; 4] = bytes
        .get(12..16)
        .and_then(|b| b.try_into().ok())
        .context("GLB has no JSON chunk header")?;
    let clen = u32::from_le_bytes(clen_bytes) as usize;
    let chunk = bytes
        .get(20..20 + clen)
        .context("GLB JSON chunk is truncated")?;
    let doc: Value = serde_json::from_slice(chunk).context("parsing GLB JSON chunk")?;

    let count = |key: &str| doc.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    let accessors = doc.get("accessors").and_then(Value::as_array);
    let mut tris: u64 = 0;
    for mesh in doc
        .get("meshes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for prim in mesh
            .get("primitives")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(idx) = prim.get("indices").and_then(Value::as_u64) {
                let acc = accessors
                    .and_then(|a| a.get(idx as usize))
                    .context("primitive indices point past accessors")?;
                tris += acc.get("count").and_then(Value::as_u64).unwrap_or(0) / 3;
            }
        }
    }
    let names: Vec<Value> = doc
        .get("animations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(20)
        .map(|a| a.get("name").cloned().unwrap_or(Value::Null))
        .collect();
    Ok(json!({
        "nodes": count("nodes"),
        "meshes": count("meshes"),
        "materials": count("materials"),
        "images": count("images"),
        "animations": count("animations"),
        "skins": count("skins"),
        "tris": tris,
        "extensions": doc.get("extensionsUsed").cloned().unwrap_or_else(|| json!([])),
        "animation_names": names,
    }))
}

/// Python `_bpyx.object_mode()`: leave a non-object mode before touching the data.
fn object_mode(b: &mut Block) {
    b.set(
        "_ob",
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .attr("objects")
            .attr("active"),
    );
    b.if_(
        name("_ob").and(name("_ob").attr("mode").ne(s("OBJECT"))),
        |t| {
            t.expr(
                name("bpy")
                    .attr("ops")
                    .attr("object")
                    .method("mode_set", vec![kw("mode", s("OBJECT"))]),
            );
        },
    );
}

/// Blender-side read of the scene: object records, collections, actions and the file path.
pub fn inspect_program() -> Block {
    let mut b = Block::new();
    object_mode(&mut b);
    b.def("_action_users", &["a"], |d| {
        d.set("out", py::list(vec![]));
        d.for_(name("sl"), name("a").attr("slots"), |f| {
            f.if_(name("sl").attr("target_id_type").eq(s("OBJECT")), |i| {
                i.for_(name("u"), name("sl").method("users", vec![]), |g| {
                    g.expr(name("out").method("append", vec![pos(name("u").attr("name"))]));
                });
            });
        });
        d.ret(name("out"));
    });
    let o = || name("o");
    let in_scene = o()
        .attr("name")
        .in_(name("bpy").attr("context").attr("scene").attr("objects"));
    let record = py::dict(vec![
        (s("name"), o().attr("name")),
        (s("type"), o().attr("type")),
        (
            s("parent"),
            ternary(
                o().attr("parent").not_identical_none(),
                o().attr("parent").attr("name"),
                none(),
            ),
        ),
        (s("scale"), call("list", vec![pos(o().attr("scale"))])),
        (
            s("has_ngon"),
            ternary(
                o().attr("type").eq(s("MESH")),
                call(
                    "any",
                    vec![pos(py::comp(
                        call("len", vec![pos(name("p").attr("vertices"))]).gt(py::int(4)),
                        name("p"),
                        o().attr("data").attr("polygons"),
                        None,
                    ))],
                ),
                boolean(false),
            ),
        ),
        (
            s("children_recursive"),
            py::comp(
                name("c").attr("name"),
                name("c"),
                o().attr("children_recursive"),
                None,
            ),
        ),
        (
            s("selected"),
            ternary(
                in_scene.clone(),
                o().method("select_get", vec![]),
                boolean(false),
            ),
        ),
        (
            s("visible"),
            ternary(in_scene, o().method("visible_get", vec![]), boolean(false)),
        ),
    ]);
    let collections = call(
        "dict",
        vec![pos(py::comp(
            tuple(vec![
                name("c").attr("name"),
                py::comp(
                    name("o").attr("name"),
                    name("o"),
                    name("c").attr("all_objects"),
                    None,
                ),
            ]),
            name("c"),
            name("bpy").attr("data").attr("collections"),
            None,
        ))],
    );
    let actions = py::comp(
        py::dict(vec![
            (s("name"), name("a").attr("name")),
            (s("users"), call("_action_users", vec![pos(name("a"))])),
        ]),
        name("a"),
        name("bpy").attr("data").attr("actions"),
        None,
    );
    b.push(blender::emit_result(vec![
        ("filepath", name("bpy").attr("data").attr("filepath")),
        (
            "objects",
            py::comp(
                record,
                name("o"),
                name("bpy").attr("data").attr("objects"),
                None,
            ),
        ),
        (
            "scene_order",
            py::comp(
                name("o").attr("name"),
                name("o"),
                name("bpy").attr("context").attr("scene").attr("objects"),
                None,
            ),
        ),
        ("collections", collections),
        ("actions", actions),
    ]));
    b
}

/// Blender-side export: for each job select its members (`_bpyx.select_only`), zero a batch
/// root's location while exporting, restore it, and report each operator's result set.
pub fn export_program(fmt: Fmt, kwargs: &Kwargs, jobs: &[Job]) -> Block {
    let mut b = Block::new();
    object_mode(&mut b);
    let objects = || name("bpy").attr("data").attr("objects");
    let view = || {
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .attr("objects")
    };
    b.set("_out", py::list(vec![]));
    for job in jobs {
        let Some(first) = job.members.first() else {
            continue;
        };
        b.for_(name("_o"), view(), |t| {
            t.expr(name("_o").method("select_set", vec![pos(boolean(false))]));
        });
        for m in &job.members {
            b.expr(
                objects()
                    .at(s(m))
                    .method("select_set", vec![pos(boolean(true))]),
            );
        }
        b.assign(view().attr("active"), objects().at(s(first)));

        let mut args: Vec<Arg> = vec![kw("filepath", s(&job.path.to_string_lossy()))];
        args.extend(kwargs.iter().map(|(k, v)| kw(k, v.expr())));
        let export = Expr::Call(Box::new(fmt.op()), args);
        match &job.root {
            None => {
                b.set("_res", export);
            }
            Some(root) => {
                let root_loc = || name("_root").attr("location");
                b.set("_root", objects().at(s(root)));
                b.set("_loc", call("tuple", vec![pos(root_loc())]));
                b.assign(
                    root_loc(),
                    tuple(vec![py::float(0.0), py::float(0.0), py::float(0.0)]),
                );
                b.try_(
                    "_e",
                    |t| {
                        t.set("_res", export);
                    },
                    |h| {
                        h.assign(root_loc(), name("_loc"));
                        h.raise(name("_e"));
                    },
                );
                b.assign(root_loc(), name("_loc"));
            }
        }
        b.expr(name("_out").method(
            "append",
            vec![pos(call(
                "sorted",
                vec![pos(call("list", vec![pos(name("_res"))]))],
            ))],
        ));
    }
    b.push(blender::emit_result(vec![("results", name("_out"))]));
    b
}

/// One `export-asset` invocation, as the CLI parses it.
pub struct Request {
    pub preset: Preset,
    pub objects: Vec<String>,
    pub collection: Option<String>,
    pub out: String,
    pub batch: bool,
    pub no_anim: bool,
    pub draco: bool,
    pub set: Vec<String>,
}

/// Full run: scene inspection, decisions in Rust, export in Blender, then file checks in Rust.
pub fn run(req: &Request, blend: Option<&Path>) -> Result<Value> {
    let (fmt, mut kwargs) = preset(req.preset);
    if req.no_anim {
        match fmt {
            Fmt::Fbx => put(&mut kwargs, "bake_anim", Val::Bool(false)),
            Fmt::Gltf => put(&mut kwargs, "export_animations", Val::Bool(false)),
            Fmt::Usd => put(&mut kwargs, "export_animation", Val::Bool(false)),
        }
    }
    if req.draco && fmt == Fmt::Gltf {
        put(
            &mut kwargs,
            "export_draco_mesh_compression_enable",
            Val::Bool(true),
        );
        put(
            &mut kwargs,
            "export_meshopt_compression_enable",
            Val::Bool(false),
        );
    }
    for item in &req.set {
        let (k, v) = item
            .split_once('=')
            .ok_or_else(|| anyhow!("ValueError: not enough values to unpack: {item:?}"))?;
        put(&mut kwargs, k, coerce(v));
    }

    let inspect: Inspect = serde_json::from_value(blender::execute(inspect_program(), blend)?)
        .context("reading scene facts")?;
    let collection = req.collection.as_deref().filter(|c| !c.is_empty());
    let obs = inspect.gather(&req.objects, collection)?;
    let Some(first) = obs.first() else {
        bail!("ValueError: nothing to export");
    };
    let warn = warnings(&inspect, fmt, &mut kwargs, &obs)?;

    let folder = blend_folder(&inspect.filepath);
    let out_path = output_path(&req.out, fmt, first, &folder);
    let out_dir = Path::new(&out_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = out_dir {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let jobs = if req.batch {
        batch_jobs(&inspect, &obs, &out_path, fmt)?
    } else {
        vec![Job {
            path: PathBuf::from(&out_path),
            members: obs.clone(),
            root: None,
        }]
    };

    let produced = blender::execute(export_program(fmt, &kwargs, &jobs), blend)?;
    let results = produced
        .get("results")
        .and_then(Value::as_array)
        .context("Blender returned no export results")?;

    let mut files = Vec::new();
    for (job, res) in jobs.iter().zip(results) {
        let exists = job.path.exists();
        let finished = res == &json!(["FINISHED"]);
        let ok = finished && exists;
        let size = fs::metadata(&job.path).map_or(0, |m| m.len());
        let kb = if exists {
            json!((size as f64 / 1024.0 * 10.0).round() / 10.0)
        } else {
            json!(0)
        };
        let mut rec = json!({
            "file": job.path.to_string_lossy(),
            "ok": ok,
            "kb": kb,
            "objects": job.members,
        });
        if job.path.extension().and_then(|e| e.to_str()) == Some("glb") && ok {
            let bytes =
                fs::read(&job.path).with_context(|| format!("reading {}", job.path.display()))?;
            rec["summary"] = glb_summary(&bytes)?;
        }
        files.push(rec);
    }
    let all_ok = files.iter().all(|f| f["ok"] == json!(true));
    Ok(json!({
        "ok": all_ok,
        "preset": req.preset.to_possible_value().map_or_else(String::new, |v| v.get_name().to_owned()),
        "format": fmt.label(),
        "files": files,
        "warnings": warn,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inspect(value: Value) -> anyhow::Result<Inspect> {
        Ok(serde_json::from_value(value)?)
    }

    fn rec(name: &str, kind: &str, parent: Option<&str>, children: &[&str]) -> Value {
        json!({
            "name": name, "type": kind, "parent": parent, "scale": [1.0, 1.0, 1.0],
            "has_ngon": false, "children_recursive": children, "in_scene": true,
            "selected": false, "visible": true,
        })
    }

    #[test]
    fn unreal_preset_overrides_fbx_base() {
        let (fmt, kwargs) = preset(Preset::Unreal);
        assert_eq!(fmt, Fmt::Fbx);
        assert_eq!(
            get(&kwargs, "apply_scale_options"),
            Some(&st("FBX_SCALE_UNITS"))
        );
        assert_eq!(get(&kwargs, "use_tspace"), Some(&Val::Bool(true)));
        assert_eq!(get(&kwargs, "axis_up"), Some(&st("Y")));
    }

    #[test]
    fn roblox_turns_off_tspace_and_copies_paths() {
        let (_, kwargs) = preset(Preset::Roblox);
        assert_eq!(get(&kwargs, "use_tspace"), Some(&Val::Bool(false)));
        assert_eq!(get(&kwargs, "path_mode"), Some(&st("COPY")));
    }

    #[test]
    fn coerce_follows_python_order() {
        assert_eq!(coerce("85"), Val::Int(85));
        assert_eq!(coerce("0.5"), Val::Float(0.5));
        assert_eq!(coerce("FALSE"), Val::Bool(false));
        assert_eq!(coerce("Y"), Val::Str("Y".into()));
    }

    #[test]
    fn gather_adds_children_and_armature_parent() -> anyhow::Result<()> {
        let scene = inspect(json!({
            "filepath": "/p/a.blend",
            "objects": [rec("Rig", "ARMATURE", None, &["Body"]), rec("Body", "MESH", Some("Rig"), &[])],
            "scene_order": ["Rig", "Body"],
            "collections": {},
            "actions": [],
        }))?;
        let got = scene.gather(&["Body".to_owned()], None).unwrap_or_default();
        assert_eq!(got, vec!["Body".to_owned(), "Rig".to_owned()]);
        Ok(())
    }

    #[test]
    fn batch_groups_each_top_level_object_with_its_children() -> anyhow::Result<()> {
        let scene = inspect(json!({
            "filepath": "/p/a.blend",
            "objects": [
                rec("A", "MESH", None, &["A_child"]),
                rec("A_child", "MESH", Some("A"), &[]),
                rec("B", "EMPTY", None, &[]),
            ],
            "scene_order": ["A", "B"],
            "collections": {},
            "actions": [],
        }))?;
        let obs = vec!["A".to_owned(), "A_child".to_owned(), "B".to_owned()];
        let jobs = batch_jobs(&scene, &obs, "/p/export/x.fbx", Fmt::Fbx).unwrap_or_default();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].path, PathBuf::from("/p/export/A.fbx"));
        assert_eq!(jobs[0].members, vec!["A".to_owned(), "A_child".to_owned()]);
        assert_eq!(jobs[0].root.as_deref(), Some("A"));
        assert_eq!(jobs[1].members, vec!["B".to_owned()]);
        Ok(())
    }

    #[test]
    fn foreign_actions_disable_single_armature_and_warn() -> anyhow::Result<()> {
        let scene = inspect(json!({
            "filepath": "/p/a.blend",
            "objects": [rec("Hero", "ARMATURE", None, &[])],
            "scene_order": ["Hero"],
            "collections": {},
            "actions": [
                {"name": "Walk", "users": ["Hero"]},
                {"name": "RigCtl", "users": ["Control"]},
            ],
        }))?;
        let (fmt, mut kwargs) = preset(Preset::Godot);
        let warn = warnings(&scene, fmt, &mut kwargs, &["Hero".to_owned()]).unwrap_or_default();
        assert_eq!(
            get(&kwargs, "export_anim_single_armature"),
            Some(&Val::Bool(false))
        );
        assert_eq!(warn.len(), 1);
        assert!(warn[0].contains("['RigCtl']"));
        Ok(())
    }

    #[test]
    fn usd_output_gets_usdz_suffix_when_missing() {
        let folder = Path::new("/p");
        assert_eq!(
            output_path("/p/out/hero", Fmt::Usd, "Hero", folder),
            "/p/out/hero.usdz"
        );
        assert_eq!(
            output_path("/p/out/hero.usda", Fmt::Usd, "Hero", folder),
            "/p/out/hero.usda"
        );
    }

    #[test]
    fn default_output_lands_in_export_folder_beside_blend() {
        let p = output_path("", Fmt::Gltf, "Hero", Path::new("/p/scenes"));
        assert_eq!(p, "/p/scenes/export/Hero.glb");
    }

    #[test]
    fn glb_summary_reads_counts_and_triangles() -> Result<()> {
        let doc = json!({
            "nodes": [{}], "meshes": [{"primitives": [{"indices": 0}]}],
            "accessors": [{"count": 9}], "animations": [{"name": "Idle"}],
            "extensionsUsed": ["KHR_x"],
        });
        let mut json_chunk = serde_json::to_vec(&doc)?;
        while json_chunk.len() % 4 != 0 {
            json_chunk.push(b' ');
        }
        let mut bytes = b"glTF".to_vec();
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(((20 + json_chunk.len()) as u32).to_le_bytes());
        bytes.extend((json_chunk.len() as u32).to_le_bytes());
        bytes.extend(b"JSON");
        bytes.extend(json_chunk);
        let s = glb_summary(&bytes)?;
        assert_eq!(s["nodes"], json!(1));
        assert_eq!(s["tris"], json!(3));
        assert_eq!(s["animation_names"], json!(["Idle"]));
        assert_eq!(s["extensions"], json!(["KHR_x"]));
        Ok(())
    }

    #[test]
    fn export_program_zeroes_batch_root_and_restores_it() {
        let jobs = vec![Job {
            path: PathBuf::from("/p/A.glb"),
            members: vec!["A".into()],
            root: Some("A".into()),
        }];
        let src = py::render(&export_program(Fmt::Gltf, &gltf_base(), &jobs));
        assert!(src.contains("_root.location = (0.0, 0.0, 0.0)"));
        assert!(src.contains("_root.location = _loc"));
        assert!(src.contains("bpy.ops.export_scene.gltf(filepath='/p/A.glb'"));
    }
}
