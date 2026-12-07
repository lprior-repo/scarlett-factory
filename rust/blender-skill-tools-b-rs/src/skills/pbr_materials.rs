//! Port of `blender-pbr-materials`: a metal/rough Principled material from texture files or a
//! measured preset. Filename classification and texture discovery run natively; Blender receives
//! only the node-building statements for the maps that were found.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde_json::Value;

use crate::blender;
use crate::helpers;
use crate::py::{Block, Expr, boolean, call, dict, float, int, kw, list, name, pos, s, tuple};

/// Filename token -> map kind (Poly Haven, ambientCG, Substance, Quixel, UE-style suffixes).
fn token_map(tok: &str) -> Option<&'static str> {
    Some(match tok {
        "orm" | "arm" => "orm",
        "normaldx" | "nordx" | "ndx" | "normaldirectx" => "normal_dx",
        "normal" | "normalgl" | "norgl" | "nor" | "nrm" | "n" | "normalopengl" => "normal",
        "basecolor" | "basecolour" | "albedo" | "diffuse" | "diff" | "col" | "color" | "colour"
        | "bc" | "d" | "a" => "basecolor",
        "roughness" | "rough" | "rgh" | "r" => "roughness",
        "metallic" | "metalness" | "metal" | "mtl" | "m" => "metallic",
        "ao" | "occlusion" | "ambientocclusion" | "occ" => "ao",
        "height" | "displacement" | "disp" | "bump" | "h" => "height",
        "emissive" | "emission" | "emit" | "glow" | "e" => "emission",
        "opacity" | "alpha" | "mask" | "transparency" => "opacity",
        _ => return None,
    })
}

const IMG_EXT: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".tga", ".tif", ".tiff", ".exr", ".webp", ".bmp",
];

/// Map kind from filename tokens, scanning from the end so suffixes win.
pub fn classify(file_name: &str) -> Option<&'static str> {
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem);
    let stem = stem.to_lowercase();
    let toks: Vec<&str> = stem
        .split(|c: char| c == '_' || c == '-' || c == '.' || c == ' ')
        .filter(|t| !t.is_empty())
        .collect();
    for i in (0..toks.len()).rev() {
        let pair = (i > 0).then(|| format!("{}{}", toks[i - 1], toks[i]));
        let single_excluded = i == 0 && toks.len() > 1 && toks[i].len() == 1;
        if let Some(p) = pair.as_deref().and_then(token_map) {
            return Some(p);
        }
        if !single_excluded {
            if let Some(k) = token_map(toks[i]) {
                return Some(k);
            }
        }
    }
    None
}

/// Discovered maps keyed by kind, plus whether the normal map is DirectX (green flipped).
#[derive(Debug, Default)]
pub struct Maps {
    pub files: BTreeMap<&'static str, PathBuf>,
    pub dx: bool,
}

/// Mirrors `_find_textures`: directories contribute their sorted image files; the first file of
/// each kind wins; a DirectX normal stands in for a missing OpenGL normal.
pub fn find_textures(textures: &[String], blend: Option<&Path>) -> Result<Maps> {
    let mut files: Vec<PathBuf> = Vec::new();
    for raw in textures {
        let p = helpers::abspath(raw, blend)?;
        if p.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(&p)?
                .collect::<std::io::Result<Vec<_>>>()?
                .into_iter()
                .map(|e| e.path())
                .collect();
            entries.sort();
            files.extend(entries.into_iter().filter(|f| {
                let lower = f.to_string_lossy().to_lowercase();
                IMG_EXT.iter().any(|e| lower.ends_with(e))
            }));
        } else if p.is_file() {
            files.push(p);
        }
    }
    let mut maps = Maps::default();
    for f in files {
        let Some(file_name) = f.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if let Some(k) = classify(&file_name) {
            maps.files.entry(k).or_insert(f);
        }
    }
    if let Some(dx) = maps.files.remove("normal_dx") {
        if !maps.files.contains_key("normal") {
            maps.files.insert("normal", dx);
            maps.dx = true;
        }
    }
    Ok(maps)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Preset {
    Gold,
    Silver,
    Copper,
    Iron,
    Aluminum,
    Chrome,
    Titanium,
    Brass,
    Plastic,
    Rubber,
    Wood,
    Concrete,
    Glass,
    Water,
    Skin,
    Fabric,
    Paint,
    Ceramic,
}

impl Preset {
    fn key(self) -> &'static str {
        match self {
            Self::Gold => "gold",
            Self::Silver => "silver",
            Self::Copper => "copper",
            Self::Iron => "iron",
            Self::Aluminum => "aluminum",
            Self::Chrome => "chrome",
            Self::Titanium => "titanium",
            Self::Brass => "brass",
            Self::Plastic => "plastic",
            Self::Rubber => "rubber",
            Self::Wood => "wood",
            Self::Concrete => "concrete",
            Self::Glass => "glass",
            Self::Water => "water",
            Self::Skin => "skin",
            Self::Fabric => "fabric",
            Self::Paint => "paint",
            Self::Ceramic => "ceramic",
        }
    }

    /// Linear base color (F0 for metals), roughness, metallic (Unreal / physicallybased.info data).
    fn spec(self) -> ([f64; 3], f64, i64) {
        match self {
            Self::Gold => ([1.0, 0.766, 0.336], 0.25, 1),
            Self::Silver => ([0.972, 0.960, 0.915], 0.2, 1),
            Self::Copper => ([0.955, 0.638, 0.538], 0.3, 1),
            Self::Iron => ([0.560, 0.570, 0.580], 0.45, 1),
            Self::Aluminum => ([0.913, 0.922, 0.924], 0.35, 1),
            Self::Chrome => ([0.550, 0.556, 0.554], 0.08, 1),
            Self::Titanium => ([0.542, 0.497, 0.449], 0.35, 1),
            Self::Brass => ([0.910, 0.778, 0.423], 0.3, 1),
            Self::Plastic => ([0.214, 0.214, 0.214], 0.4, 0),
            Self::Rubber => ([0.023, 0.023, 0.023], 0.85, 0),
            Self::Wood => ([0.287, 0.153, 0.074], 0.65, 0),
            Self::Concrete => ([0.262, 0.258, 0.246], 0.9, 0),
            Self::Glass => ([1.0, 1.0, 1.0], 0.0, 0),
            Self::Water => ([1.0, 1.0, 1.0], 0.0, 0),
            Self::Skin => ([0.651, 0.426, 0.338], 0.5, 0),
            Self::Fabric => ([0.3, 0.3, 0.3], 0.9, 0),
            Self::Paint => ([0.5, 0.05, 0.05], 0.35, 0),
            Self::Ceramic => ([0.8, 0.8, 0.78], 0.15, 0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Alpha {
    Clip,
    Blend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Displacement {
    Bump,
    Both,
}

pub struct Options {
    pub name: String,
    pub textures: Vec<String>,
    pub preset: Option<Preset>,
    /// sRGB 0-1 override of the preset base color.
    pub color: Option<[f64; 3]>,
    pub objects: Vec<String>,
    pub tile: f64,
    pub alpha: Option<Alpha>,
    pub displacement: Displacement,
    pub dx_normal: bool,
    pub save: Option<String>,
}

fn srgb_to_lin(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn file_expr(p: &Path) -> Expr {
    s(&p.to_string_lossy())
}

fn base_name(p: &Path) -> Expr {
    s(&p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default())
}

fn dx(o: &Options, maps: &Maps) -> bool {
    o.dx_normal || maps.dx
}

/// `_tex(path, y, colorspace, label)`: loads an image and wires it to the mapping node.
fn def_tex(b: &mut Block) {
    b.def("_tex", &["path", "y", "cs", "label"], |d| {
        d.set(
            "img",
            name("bpy").attr("data").attr("images").method(
                "load",
                vec![pos(name("path")), kw("check_existing", boolean(true))],
            ),
        );
        d.assign(
            name("img").attr("colorspace_settings").attr("name"),
            name("cs"),
        );
        d.set(
            "n",
            name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeTexImage"))]),
        );
        d.assign(name("n").attr("image"), name("img"));
        d.assign(
            name("n").attr("location"),
            tuple(vec![int(-700), name("y")]),
        );
        d.assign(name("n").attr("label"), name("label"));
        d.expr(name("nt").attr("links").method(
            "new",
            vec![
                pos(name("mapping").attr("outputs").at(s("Vector"))),
                pos(name("n").attr("inputs").at(s("Vector"))),
            ],
        ));
        d.ret(name("n"));
    });
}

/// `_gltf_group()`: the "glTF Material Output" group that carries AO into glTF export.
fn def_gltf_group(b: &mut Block) {
    b.def("_gltf_group", &[], |d| {
        d.set(
            "g",
            name("bpy")
                .attr("data")
                .attr("node_groups")
                .method("get", vec![pos(s("glTF Material Output"))]),
        );
        d.if_(name("g").is_none(), |t| {
            t.set(
                "g",
                name("bpy").attr("data").attr("node_groups").method(
                    "new",
                    vec![pos(s("glTF Material Output")), pos(s("ShaderNodeTree"))],
                ),
            );
            t.expr(name("g").attr("interface").method(
                "new_socket",
                vec![
                    pos(s("Occlusion")),
                    kw("in_out", s("INPUT")),
                    kw("socket_type", s("NodeSocketFloat")),
                ],
            ));
            t.expr(
                name("g")
                    .attr("nodes")
                    .method("new", vec![pos(s("NodeGroupOutput"))]),
            );
            t.set(
                "gi",
                name("g")
                    .attr("nodes")
                    .method("new", vec![pos(s("NodeGroupInput"))]),
            );
            t.assign(name("gi").attr("location"), tuple(vec![int(-200), int(0)]));
        });
        d.ret(name("g"));
    });
}

fn new_node(b: &mut Block, var: &str, kind: &str) {
    b.set(
        var,
        name("nt").attr("nodes").method("new", vec![pos(s(kind))]),
    );
}

fn set_loc(b: &mut Block, var: &str, x: i64, y: i64) {
    b.assign(name(var).attr("location"), tuple(vec![int(x), int(y)]));
}

fn set_default(b: &mut Block, node: &str, sock: &str, value: Expr) {
    b.assign(
        name(node).attr("inputs").at(s(sock)).attr("default_value"),
        value,
    );
}

fn out(node: &str, sock: &str) -> Expr {
    name(node).attr("outputs").at(s(sock))
}

fn inp(node: &str, sock: &str) -> Expr {
    name(node).attr("inputs").at(s(sock))
}

fn link(b: &mut Block, from: Expr, to: Expr) {
    b.expr(
        name("nt")
            .attr("links")
            .method("new", vec![pos(from), pos(to)]),
    );
}

/// `_tex(...)` call for a discovered map, or `None` when the kind was not found.
fn tex_call(maps: &Maps, key: &str, y: i64, cs: &str) -> Option<Expr> {
    maps.files.get(key).map(|p| {
        call(
            "_tex",
            vec![pos(file_expr(p)), pos(int(y)), pos(s(cs)), pos(s(key))],
        )
    })
}

fn preset_block(b: &mut Block, o: &Options, p: Preset) {
    let (mut base, rough, metal) = p.spec();
    if let Some(c) = o.color {
        base = c.map(srgb_to_lin);
    }
    let rgb = |c: [f64; 3]| tuple(vec![float(c[0]), float(c[1]), float(c[2]), int(1)]);
    set_default(b, "bsdf", "Base Color", rgb(base));
    set_default(b, "bsdf", "Roughness", float(rough));
    set_default(b, "bsdf", "Metallic", int(metal));
    b.assign(name("mat").attr("diffuse_color"), rgb(base));
    b.assign(name("mat").attr("roughness"), float(rough));
    b.assign(name("mat").attr("metallic"), int(metal));
    match p {
        Preset::Glass | Preset::Water => {
            set_default(b, "bsdf", "Transmission Weight", float(1.0));
            let ior = if p == Preset::Water { 1.33 } else { 1.5 };
            set_default(b, "bsdf", "IOR", float(ior));
        }
        Preset::Skin => {
            set_default(b, "bsdf", "Subsurface Weight", float(1.0));
            set_default(
                b,
                "bsdf",
                "Subsurface Radius",
                tuple(vec![float(1.0), float(0.35), float(0.2)]),
            );
            set_default(b, "bsdf", "Subsurface Scale", float(0.01));
        }
        Preset::Fabric => set_default(b, "bsdf", "Sheen Weight", float(0.5)),
        Preset::Paint => {
            set_default(b, "bsdf", "Coat Weight", float(1.0));
            set_default(b, "bsdf", "Coat Roughness", float(0.05));
        }
        _ => {}
    }
}

/// Filename-discovered maps wired into the node tree, in the same node order as the Python original.
fn texture_block(b: &mut Block, o: &Options, maps: &Maps) {
    new_node(b, "coord", "ShaderNodeTexCoord");
    set_loc(b, "coord", -1300, 0);
    new_node(b, "mapping", "ShaderNodeMapping");
    set_loc(b, "mapping", -1100, 0);
    set_default(
        b,
        "mapping",
        "Scale",
        tuple(vec![float(o.tile), float(o.tile), float(o.tile)]),
    );
    link(b, out("coord", "UV"), inp("mapping", "Vector"));
    def_tex(b);

    if let Some(c) = tex_call(maps, "basecolor", 400, "sRGB") {
        b.set("n", c);
        link(b, out("n", "Color"), inp("bsdf", "Base Color"));
        if o.alpha.is_some() && !maps.files.contains_key("opacity") {
            link(b, out("n", "Alpha"), inp("bsdf", "Alpha"));
        }
    }

    let mut ao_out: Option<Expr> = None;
    if let Some(c) = tex_call(maps, "orm", 100, "Non-Color") {
        b.set("n", c);
        new_node(b, "sep", "ShaderNodeSeparateColor");
        set_loc(b, "sep", -400, 100);
        link(b, out("n", "Color"), inp("sep", "Color"));
        link(b, out("sep", "Green"), inp("bsdf", "Roughness"));
        link(b, out("sep", "Blue"), inp("bsdf", "Metallic"));
        ao_out = Some(out("sep", "Red"));
    } else {
        if let Some(c) = tex_call(maps, "roughness", 100, "Non-Color") {
            link(
                b,
                c.attr("outputs").at(s("Color")),
                inp("bsdf", "Roughness"),
            );
        }
        if let Some(c) = tex_call(maps, "metallic", -100, "Non-Color") {
            link(b, c.attr("outputs").at(s("Color")), inp("bsdf", "Metallic"));
        }
        if let Some(c) = tex_call(maps, "ao", 250, "Non-Color") {
            ao_out = Some(c.attr("outputs").at(s("Color")));
        }
    }
    // Principled has no AO input: the glTF group carries it to export.
    if let Some(ao) = ao_out {
        def_gltf_group(b);
        b.set(
            "grp",
            name("nt")
                .attr("nodes")
                .method("new", vec![pos(s("ShaderNodeGroup"))]),
        );
        b.assign(name("grp").attr("node_tree"), call("_gltf_group", vec![]));
        set_loc(b, "grp", 400, -250);
        link(b, ao, inp("grp", "Occlusion"));
    }

    if let Some(c) = tex_call(maps, "normal", -350, "Non-Color") {
        b.set("n", c);
        new_node(b, "nm", "ShaderNodeNormalMap");
        set_loc(b, "nm", -200, -350);
        b.set("src", out("n", "Color"));
        if dx(o, maps) {
            // DirectX (Y-) -> OpenGL (Y+): invert green.
            new_node(b, "fsep", "ShaderNodeSeparateColor");
            new_node(b, "inv", "ShaderNodeMath");
            b.assign(name("inv").attr("operation"), s("SUBTRACT"));
            b.assign(
                name("inv").attr("inputs").at(int(0)).attr("default_value"),
                float(1.0),
            );
            new_node(b, "comb", "ShaderNodeCombineColor");
            set_loc(b, "fsep", -450, -500);
            set_loc(b, "inv", -450, -650);
            set_loc(b, "comb", -300, -500);
            link(b, out("n", "Color"), inp("fsep", "Color"));
            link(
                b,
                out("fsep", "Green"),
                name("inv").attr("inputs").at(int(1)),
            );
            link(b, out("fsep", "Red"), inp("comb", "Red"));
            link(b, out("inv", "Value"), inp("comb", "Green"));
            link(b, out("fsep", "Blue"), inp("comb", "Blue"));
            b.set("src", out("comb", "Color"));
        }
        link(b, name("src"), inp("nm", "Color"));
        link(b, out("nm", "Normal"), inp("bsdf", "Normal"));
    }

    if let Some(c) = tex_call(maps, "emission", -550, "sRGB") {
        link(
            b,
            c.attr("outputs").at(s("Color")),
            inp("bsdf", "Emission Color"),
        );
        set_default(b, "bsdf", "Emission Strength", float(1.0));
    }
    if let Some(c) = tex_call(maps, "opacity", -750, "Non-Color") {
        link(b, c.attr("outputs").at(s("Color")), inp("bsdf", "Alpha"));
    }
    if let Some(c) = tex_call(maps, "height", -950, "Non-Color") {
        b.set("h", c);
        new_node(b, "disp", "ShaderNodeDisplacement");
        set_loc(b, "disp", 200, -500);
        set_default(b, "disp", "Scale", float(0.02));
        set_default(b, "disp", "Midlevel", float(0.5));
        link(b, out("h", "Color"), inp("disp", "Height"));
        link(b, out("disp", "Displacement"), inp("out", "Displacement"));
        let method = if o.displacement == Displacement::Both {
            "BOTH"
        } else {
            "BUMP"
        };
        b.assign(name("mat").attr("displacement_method"), s(method));
    }
}

/// Result fields: the preset, each map kind with its file name (DirectX flip flagged).
fn found_entries(o: &Options, maps: &Maps) -> Vec<(&'static str, Expr)> {
    let mut v = Vec::new();
    if let Some(p) = o.preset {
        v.push(("preset", s(p.key())));
    }
    let keys: &[&'static str] = if maps.files.contains_key("orm") {
        &["basecolor", "orm"]
    } else {
        &["basecolor", "roughness", "metallic", "ao"]
    };
    for &k in keys {
        if let Some(p) = maps.files.get(k) {
            v.push((k, base_name(p)));
        }
    }
    if let Some(p) = maps.files.get("normal") {
        v.push(("normal", base_name(p)));
        if dx(o, maps) {
            v.push(("normal_flipped_from_dx", boolean(true)));
        }
    }
    for k in ["emission", "opacity", "height"] {
        if let Some(p) = maps.files.get(k) {
            v.push((k, base_name(p)));
        }
    }
    v
}

pub fn program(o: &Options, maps: &Maps) -> Block {
    let mut b = Block::new();
    b.set(
        "mat",
        name("bpy")
            .attr("data")
            .attr("materials")
            .method("get", vec![pos(s(&o.name))])
            .or(name("bpy")
                .attr("data")
                .attr("materials")
                .method("new", vec![pos(s(&o.name))])),
    );
    b.set("nt", name("mat").attr("node_tree"));
    b.for_(
        name("n"),
        call("list", vec![pos(name("nt").attr("nodes"))]),
        |t| {
            t.expr(
                name("nt")
                    .attr("nodes")
                    .method("remove", vec![pos(name("n"))]),
            );
        },
    );
    new_node(&mut b, "out", "ShaderNodeOutputMaterial");
    set_loc(&mut b, "out", 400, 0);
    new_node(&mut b, "bsdf", "ShaderNodeBsdfPrincipled");
    link(&mut b, out("bsdf", "BSDF"), inp("out", "Surface"));

    if let Some(p) = o.preset {
        preset_block(&mut b, o, p);
    }
    if !o.textures.is_empty() {
        texture_block(&mut b, o, maps);
    }
    if let Some(a) = o.alpha {
        let mode = if a == Alpha::Blend {
            "BLENDED"
        } else {
            "DITHERED"
        };
        b.assign(name("mat").attr("surface_render_method"), s(mode));
    }

    b.set("assigned", list(vec![]));
    if !o.objects.is_empty() {
        helpers::select_objects(&mut b, "obs", &o.objects, &["MESH"]);
        b.for_(name("ob"), name("obs"), |t| {
            t.if_else(
                name("ob").attr("data").attr("materials"),
                |a| {
                    a.assign(
                        name("ob").attr("data").attr("materials").at(int(0)),
                        name("mat"),
                    );
                },
                |e| {
                    e.expr(
                        name("ob")
                            .attr("data")
                            .attr("materials")
                            .method("append", vec![pos(name("mat"))]),
                    );
                },
            );
            t.expr(name("assigned").method("append", vec![pos(name("ob").attr("name"))]));
        });
    }
    if let Some(path) = &o.save {
        helpers::save_blend(&mut b, path);
    }

    let fields = vec![
        ("ok", boolean(true)),
        ("material", name("mat").attr("name")),
        (
            "maps",
            dict(
                found_entries(o, maps)
                    .into_iter()
                    .map(|(k, v)| (s(k), v))
                    .collect(),
            ),
        ),
        ("assigned", name("assigned")),
    ];
    b.push(blender::emit_result(fields));
    b
}

pub fn run(o: &Options, blend: Option<&Path>) -> Result<Value> {
    let maps = if o.textures.is_empty() {
        Maps::default()
    } else {
        find_textures(&o.textures, blend)?
    };
    if !o.textures.is_empty() && o.preset.is_none() && maps.files.is_empty() {
        bail!("no recognizable texture maps in {:?}", o.textures);
    }
    blender::execute(program(o, &maps), blend)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::py::render;

    fn base() -> Options {
        Options {
            name: "M_Test".into(),
            textures: Vec::new(),
            preset: None,
            color: None,
            objects: Vec::new(),
            tile: 1.0,
            alpha: None,
            displacement: Displacement::Bump,
            dx_normal: false,
            save: None,
        }
    }

    #[test]
    fn classify_reads_suffix_tokens() {
        assert_eq!(classify("crate_basecolor.png"), Some("basecolor"));
        assert_eq!(classify("crate_nor_dx.png"), Some("normal_dx"));
        assert_eq!(classify("crate_ARM.jpg"), Some("orm"));
        assert_eq!(classify("crate_unknown.png"), None);
    }

    #[test]
    fn preset_program_sets_metal_values_and_emits_result() {
        let mut o = base();
        o.preset = Some(Preset::Gold);
        let src = render(&program(&o, &Maps::default()));
        assert!(src.contains("'Metallic'"));
        assert!(src.contains("'M_Test'"));
        assert!(src.contains("'preset': 'gold'"));
    }
}
