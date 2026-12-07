//! `blender-tools-b`: native entry points for the group-B Blender skill helpers.
//!
//! Blender-side work is emitted as Python at runtime by [`py`] and run headless by [`blender`];
//! no Python source is stored on disk.

mod blender;
mod helpers;
mod py;
mod pyrepr;
mod skills;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use skills::batch_process;
use skills::decal;
use skills::export_asset::{self, Preset, Request};
use skills::geometry_nodes;
use skills::hair_grooming;
use skills::hardsurface_stack;
use skills::make_lods::{self, Options as LodOptions};
use skills::mesh_stats;
use skills::pbr_materials;
use skills::scene_audit;
use skills::sim_setup;
use skills::toon_setup;

use skills::lightning;
use skills::render_batch::{self, Device, Format, Options as RenderOptions};
use skills::retopo_uv;
use skills::sculpt_ops;
use skills::shapekeys;
use skills::smart_material;
use skills::track_camera;
use skills::turntable;
use skills::vse_edit;

#[derive(Parser)]
#[command(
    name = "blender-tools-b",
    about = "Native Blender skill helpers (group B)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Export objects/collections with an engine preset, then verify the files.
    ExportAsset(ExportAssetArgs),
    /// Budget report: tris/verts, materials, textures and VRAM against a platform budget.
    MeshStats(MeshStatsArgs),
    /// LOD chain `<name>_LOD1..N` via Decimate, optionally after a merge-by-distance cleanup.
    MakeLods(MakeLodsArgs),
    /// Face shape keys: create ARKit/viseme sets, split, mirror, report, drive.
    ShapeKeys(ShapeKeysArgs),
    /// Auto retopo: low-poly copy at a triangle budget (Quadriflow, Decimate, planar).
    AutoRetopo(AutoRetopoArgs),
    /// Texel density: measure px/m per island; optionally scale to a target and repack.
    TexelDensity(TexelDensityArgs),
    /// Unwrap (smart, seams, min_stretch) and pack UV islands, optional lightmap layer.
    UvPack(UvPackArgs),
    /// Geometry-nodes trees from a JSON spec; apply as a modifier; describe node sockets.
    GeometryNodes(GeometryNodesArgs),
    /// Hair grooming: surface to live curves, or curves to game cards with a color atlas.
    HairGrooming(HairGroomingArgs),
    /// Hard-surface modifier stack: booleans, Bevel, preset finish, optional apply.
    ApplyStack(ApplyStackArgs),
    /// Look-dev scene: framed camera, studio/HDRI light rig, optional backdrop, looping turntable.
    Turntable(TurntableArgs),
    /// Procedural sculpt ops on objects (remesh, mirror, multires, displace, smooth, apply).
    Sculpt(SculptArgs),
    /// Metal/rough Principled material from texture files or a measured preset.
    PbrMaterial(PbrMaterialArgs),
    /// Batch over files: inventory, re-export, or run a subcommand once per `.blend`.
    BatchProcess(BatchProcessArgs),
    /// Render stills or animations with quality presets, GPU selection and per-camera batches.
    RenderBatch(RenderBatchArgs),
    /// Audit scene hygiene: units, scale/rotation, names, scene-root objects, materials, images,
    /// orphans and far origins; optional fixes (purge|scale|paths).
    SceneAudit(SceneAuditArgs),
    SimSetup(SimSetupArgs),
    /// Toon/cel look: banded shading, shadow tint, rim, outlines, smooth normals, Line Art; reversible.
    ToonSetup(ToonSetupArgs),
    TrackCamera(TrackCameraArgs),
    /// Assemble a video edit in the Video Sequencer: clips with crossfades, title, music bed with
    /// fade-out; renders H.264 MP4 or PNG frames. Builds into its own scene.
    VseEdit(VseEditArgs),
    /// Decal mesh conformed to a surface: shrinkwrap at a fixed offset, measured gap, alpha material.
    Decal(DecalArgs),
    /// Reversible wear/grime/dust/rust layers on Principled materials, driven by curvature.
    SmartMaterial(SmartMaterialArgs),

    /// Storm lightning: keyed multi-stroke flashes, a cloud-lit flash light, branching bolt, sky flash.
    Lightning(LightningArgs),
}

#[derive(clap::Args)]
struct ExportAssetArgs {
    /// Open .blend to export from (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
    /// Engine preset.
    #[arg(long, value_enum, default_value = "gltf")]
    preset: Preset,
    /// Object names (children included); default: selected, else visible meshes/armatures.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Export this collection instead of --objects.
    #[arg(long)]
    collection: Option<String>,
    /// Output file; default `<blend folder>/export/<first object><ext>`.
    #[arg(long, default_value = "")]
    out: String,
    /// One file per top-level object, at the world origin.
    #[arg(long)]
    batch: bool,
    /// Skip animation.
    #[arg(long)]
    no_anim: bool,
    /// Draco mesh compression (glTF presets).
    #[arg(long)]
    draco: bool,
    /// Extra exporter kwargs as key=value.
    #[arg(long, num_args = 0..)]
    set: Vec<String>,
}

#[derive(clap::Args)]
struct TurntableArgs {
    /// Objects to frame; default: selected, else visible asset objects.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Light rig.
    #[arg(long, value_enum, default_value = "studio")]
    rig: turntable::Rig,
    /// Environment image for the HDRI world (`//` is blend-relative).
    #[arg(long)]
    hdri: Option<String>,
    /// HDRI world strength.
    #[arg(long, default_value_t = 1.0)]
    hdri_strength: f64,
    /// Turntable frames; 1 makes a still, N loops frames 1..N.
    #[arg(long, default_value_t = 120)]
    frames: i64,
    /// Camera focal length in mm.
    #[arg(long, default_value_t = 85.0)]
    lens: f64,
    /// Add a grey cyclorama backdrop.
    #[arg(long)]
    backdrop: bool,
    /// Camera elevation in degrees.
    #[arg(long, default_value_t = 15.0)]
    elevation: f64,
    /// Save the .blend after the scene is built.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to light (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct LightningArgs {
    /// Flashes spread randomly over the scene (ignored with --frames).
    #[arg(long, default_value_t = 2)]
    flashes: i64,
    /// Explicit flash start frames; replaces the random spread.
    #[arg(long, num_args = 0..)]
    frames: Vec<i64>,
    /// Return strokes per flash.
    #[arg(long, default_value_t = 3)]
    strokes: i64,
    /// Strike point on the ground plane (X Y); default: in view, far off the camera.
    #[arg(long, num_args = 2, value_names = ["X", "Y"])]
    at: Option<Vec<f64>>,
    /// Distance from the camera to the strike.
    #[arg(long, default_value_t = 300.0)]
    distance: f64,
    /// Height of the bolt's cloud base above the strike.
    #[arg(long, default_value_t = 450.0)]
    height: f64,
    /// Flash intensity multiplier.
    #[arg(long, default_value_t = 1.0)]
    strength: f64,
    /// Skip the branching emissive bolt.
    #[arg(long)]
    no_bolt: bool,
    /// Skip the sky flash on the world.
    #[arg(long)]
    no_sky: bool,
    /// Random seed for flash timing and bolt shape.
    #[arg(long, default_value_t = 0)]
    seed: i64,
    /// Save the .blend after the flashes are keyed.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to light (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct PbrMaterialArgs {
    /// Material name (reused if it exists; its node tree is rebuilt).
    #[arg(long, default_value = "M_Material")]
    name: String,
    /// Texture files or folders (`//` is blend-relative); maps are found by filename suffix.
    #[arg(long, num_args = 0..)]
    textures: Vec<String>,
    /// Measured preset instead of textures.
    #[arg(long, value_enum)]
    preset: Option<pbr_materials::Preset>,
    /// sRGB 0-1 base color override for the preset.
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"])]
    color: Option<Vec<f64>>,
    /// Objects to assign the material to.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// UV tile scale.
    #[arg(long, default_value_t = 1.0)]
    tile: f64,
    /// Alpha mode for alpha-driven materials.
    #[arg(long, value_enum)]
    alpha: Option<pbr_materials::Alpha>,
    /// Height displacement method.
    #[arg(long, value_enum, default_value = "bump")]
    displacement: pbr_materials::Displacement,
    /// Treat the normal map as DirectX (green flipped).
    #[arg(long)]
    dx_normal: bool,
    /// Save the .blend after the material is built.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct MakeLodsArgs {
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
    /// Object names; default: selected meshes, else visible meshes.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Decimate ratios per LOD level (default: 0.5 0.25 0.125).
    #[arg(long, num_args = 0..)]
    ratios: Vec<f64>,
    /// Decimate symmetry.
    #[arg(long)]
    symmetry: bool,
    /// Merge by distance, dissolve degenerate, delete loose before decimating.
    #[arg(long)]
    cleanup: bool,
    /// Rename the source to `<base>_LOD0`.
    #[arg(long)]
    rename: bool,
    /// Link LODs into this collection.
    #[arg(long)]
    collection: Option<String>,
    /// Save the .blend to this path after the run.
    #[arg(long)]
    save: Option<String>,
}

#[derive(clap::Args)]
struct MeshStatsArgs {
    /// Open .blend to inspect (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
    /// Object names; default: selected meshes, else visible meshes.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Platform budget.
    #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(mesh_stats::BUDGET_NAMES))]
    budget: Option<String>,
}

#[derive(clap::Args)]
struct ShapeKeysArgs {
    /// Object with the shape keys (a Basis key is created if it has none).
    #[arg(long)]
    mesh: String,
    /// Create the full key set.
    #[arg(long, value_enum)]
    create: Option<shapekeys::Create>,
    /// Split a symmetric key into its left and right halves.
    #[arg(long)]
    split: Option<String>,
    /// Mirror a sided key across the X axis.
    #[arg(long)]
    mirror: Option<String>,
    /// Report unsculpted keys and missing ARKit names (default when no action is given).
    #[arg(long)]
    report: bool,
    /// Wire a controller object's custom properties to drive the keys.
    #[arg(long)]
    drivers: Option<String>,
    /// Blend width for `--split`.
    #[arg(long, default_value_t = 0.02)]
    falloff: f64,
    /// Side naming style for `--split`.
    #[arg(long, value_enum, default_value = "arkit")]
    style: shapekeys::Style,
    /// Save the .blend after the edits.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct AutoRetopoArgs {
    /// Objects to retopologize; default: selected.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Retopology method.
    #[arg(long, value_enum, default_value = "quadriflow")]
    method: retopo_uv::Method,
    /// Triangle budget of the result.
    #[arg(long, default_value_t = 10000)]
    tris: i64,
    /// Voxel size for quadriflow's pre-remesh; 0 derives it from --tris.
    #[arg(long, default_value_t = 0.0)]
    voxel: f64,
    /// Quadriflow symmetry along X.
    #[arg(long)]
    symmetry: bool,
    /// Save the .blend after the edits.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct TexelDensityArgs {
    /// Objects to measure; default: selected.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Texture resolution the density is measured against.
    #[arg(long, default_value_t = 2048)]
    res: i64,
    /// Target px/m: scale every island to it, then repack; 0 or absent only measures.
    #[arg(long)]
    set: Option<f64>,
    /// Pixel margin between islands.
    #[arg(long, default_value_t = 8)]
    margin_px: i64,
    /// Save the .blend after the edits.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct UvPackArgs {
    /// Objects to unwrap and pack; default: selected.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Unwrap method.
    #[arg(long, value_enum, default_value = "smart")]
    method: retopo_uv::UvMethod,
    /// Angle limit in degrees for smart projection and the unwrap fallback.
    #[arg(long, default_value_t = 66.0)]
    angle: f64,
    /// Mark seams on edges sharper than this angle (degrees) before unwrapping.
    #[arg(long)]
    seams_from_sharp: Option<f64>,
    /// Texture resolution the margin is measured against.
    #[arg(long, default_value_t = 2048)]
    res: i64,
    /// Pixel margin between islands.
    #[arg(long, default_value_t = 8)]
    margin_px: i64,
    /// Also pack a UVMap_Lightmap layer.
    #[arg(long)]
    lightmap: bool,
    /// Packing shape: AABB is fast; CONCAVE is tightest but slow headless.
    #[arg(long, value_enum, default_value = "AABB")]
    shape: retopo_uv::Shape,
    /// Save the .blend after the edits.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct GeometryNodesArgs {
    /// JSON tree spec file.
    #[arg(long)]
    spec: Option<PathBuf>,
    /// Object to receive a Geometry Nodes modifier running the built tree.
    #[arg(long)]
    apply: Option<String>,
    /// `Name=value` modifier input (`@attr` reads an attribute); repeatable.
    #[arg(long = "set", num_args = 0..)]
    set: Vec<String>,
    /// Node types to describe (sockets and properties); skips building.
    #[arg(long, num_args = 0..)]
    describe: Vec<String>,
    /// Save the .blend after building.
    #[arg(long)]
    save: Option<String>,
    /// Blend file to operate on (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Hair grooming from a surface (live curves) or from a curves object (game cards + atlas).
#[derive(clap::Args)]
struct HairGroomingArgs {
    /// Surface mesh to groom (needs a UV map).
    #[arg(long)]
    surface: Option<String>,
    /// Hair curves object to convert to cards.
    #[arg(long)]
    cards: Option<String>,
    /// Surface vertex group used as the density mask.
    #[arg(long)]
    mask: Option<String>,
    #[arg(long, default_value_t = 2000.0)]
    density: f64,
    #[arg(long, default_value_t = 100000.0)]
    children: f64,
    #[arg(long, default_value_t = 0.2)]
    viewport: f64,
    #[arg(long, default_value_t = 0.12)]
    length: f64,
    #[arg(long, default_value_t = 12)]
    points: i64,
    #[arg(long, default_value_t = 0.5)]
    clump: f64,
    #[arg(long, default_value_t = 0.0)]
    curl: f64,
    #[arg(long, default_value_t = 0.8)]
    droop: f64,
    #[arg(long, default_value_t = 0.003)]
    noise: f64,
    #[arg(long, default_value_t = 0.00005)]
    radius: f64,
    #[arg(long, default_value_t = 0.65)]
    melanin: f64,
    #[arg(long, default_value_t = 0.1)]
    redness: f64,
    #[arg(long, default_value_t = 0.3)]
    roughness: f64,
    #[arg(long, default_value_t = 0)]
    seed: i64,
    /// Name for the generated hair objects.
    #[arg(long, default_value = "Hair")]
    name: String,
    #[arg(long, default_value_t = 120)]
    card_count: i64,
    #[arg(long, default_value_t = 0.012)]
    card_width: f64,
    #[arg(long, default_value_t = 8)]
    atlas_columns: i64,
    #[arg(long, default_value_t = 1024)]
    atlas_res: i64,
    /// Output directory for the atlas PNGs (`//` is blend-relative).
    #[arg(long, default_value = "//textures")]
    out: String,
    /// Save the .blend after building.
    #[arg(long)]
    save: Option<String>,
    /// Blend file to operate on (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Hard-surface modifier stack (booleans, Bevel, preset finish) with optional apply.
#[derive(clap::Args)]
struct ApplyStackArgs {
    /// Mesh objects to finish; default: selected, else visible meshes.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Stack preset.
    #[arg(long, value_enum, default_value = "midpoly")]
    preset: hardsurface_stack::Preset,
    /// Bevel width in metres (default 1% of the largest dimension).
    #[arg(long)]
    width: Option<f64>,
    /// Bevel segments (default per preset).
    #[arg(long)]
    segments: Option<i64>,
    /// Bevel angle limit in degrees.
    #[arg(long, default_value_t = 30.0)]
    angle: f64,
    /// Boolean cutter objects (wireframe, hidden from render).
    #[arg(long, num_args = 0..)]
    cutters: Vec<String>,
    /// Boolean solver.
    #[arg(long, value_enum, default_value = "EXACT")]
    solver: hardsurface_stack::Solver,
    /// Boolean operation.
    #[arg(long, value_enum, default_value = "DIFFERENCE")]
    operation: hardsurface_stack::Operation,
    /// Add a Triangulate modifier (keeps custom normals).
    #[arg(long)]
    triangulate: bool,
    /// Apply the stack's modifiers after building it.
    #[arg(long)]
    apply: bool,
    /// Save the .blend after the edits.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Procedural sculpt ops; each `--ops` value is one `kind=value` step applied in order.
#[derive(clap::Args)]
struct SculptArgs {
    /// Mesh objects; default: selected, else visible meshes.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Ops in order: remesh=<size>, mirror=<axis>, multires=<levels>, displace=<strength>,
    /// smooth=<factor>, apply, ...
    #[arg(long, num_args = 0..)]
    ops: Vec<String>,
    /// Save the .blend after the edits.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Scene hygiene audit; each `--fix` is one of purge, scale, paths (applied in that order).
#[derive(clap::Args)]
struct SceneAuditArgs {
    /// Objects to audit; default: selected, else visible objects of any type.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Fixes to apply after the audit: purge, scale, paths.
    #[arg(long, num_args = 0.., value_parser = clap::builder::PossibleValuesParser::new(["purge", "scale", "paths"]))]
    fix: Vec<String>,
    /// Save the .blend after the fixes.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to audit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Decal mesh conformed to a surface without z-fighting.
#[derive(clap::Args)]
struct DecalArgs {
    /// Object the decal conforms to.
    #[arg(long)]
    target: String,
    /// World point near the surface.
    #[arg(long, required = true, num_args = 3, value_names = ["X", "Y", "Z"], allow_hyphen_values = true)]
    at: Vec<f64>,
    /// Image file (`//` is blend-relative).
    #[arg(long)]
    image: Option<String>,
    /// Linear RGB when there is no image.
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.8, 0.8, 0.8])]
    color: Vec<f64>,
    /// Width in m (height from image aspect).
    #[arg(long, default_value_t = 0.5)]
    size: f64,
    /// Degrees about the surface normal.
    #[arg(long, default_value_t = 0.0)]
    rotation: f64,
    /// Metres above the surface.
    #[arg(long, default_value_t = 0.002)]
    offset: f64,
    /// Starting grid subdivisions (auto-doubles to 128 when the gap is too small).
    #[arg(long, default_value_t = 16)]
    subdiv: i64,
    /// Object name (default `DC_<image stem>` or `DC_Decal`).
    #[arg(long)]
    name: Option<String>,
    /// Save the .blend after the decal is built.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Smart material layers: edge wear, grime, dust, rust and breakup driven by curvature; reversible.
#[derive(clap::Args)]
struct SmartMaterialArgs {
    /// Object names; default: selected meshes, else visible ones.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Edge wear amount 0-1 (paint chipped to the under-material).
    #[arg(long, default_value_t = 0.0)]
    wear: f64,
    /// Cavity grime amount 0-1.
    #[arg(long, default_value_t = 0.0)]
    grime: f64,
    /// Top dust amount 0-1.
    #[arg(long, default_value_t = 0.0)]
    dust: f64,
    /// Rust amount 0-1.
    #[arg(long, default_value_t = 0.0)]
    rust: f64,
    /// Roughness breakup amount 0-1.
    #[arg(long, default_value_t = 0.3)]
    breakup: f64,
    /// Mask pattern scale in metres.
    #[arg(long, default_value_t = 0.1)]
    scale: f64,
    /// Curvature band width in metres (point-attribute path).
    #[arg(long, default_value_t = 0.02)]
    edge_width: f64,
    /// Curvature contrast gain.
    #[arg(long, default_value_t = 1.0)]
    gain: f64,
    /// Under-material sRGB 0-1.
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.56, 0.57, 0.58])]
    under_color: Vec<f64>,
    /// Under-material metallic 0-1.
    #[arg(long, default_value_t = 1.0)]
    under_metallic: f64,
    /// Under-material roughness 0-1.
    #[arg(long, default_value_t = 0.35)]
    under_roughness: f64,
    /// Grime colour sRGB 0-1.
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.22, 0.19, 0.15])]
    grime_color: Vec<f64>,
    /// Dust colour sRGB 0-1.
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.71, 0.67, 0.6])]
    dust_color: Vec<f64>,
    /// Baked curvature image (replaces the computed TX_Curvature attribute).
    #[arg(long)]
    curvature_map: Option<String>,
    /// Baked ambient-occlusion image for the grime mask.
    #[arg(long)]
    ao_map: Option<String>,
    /// UV map for the mask images (default: active).
    #[arg(long)]
    uv: Option<String>,
    /// Restore the original inputs and drop the layer nodes.
    #[arg(long)]
    remove: bool,
    /// Save the .blend after applying.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to edit (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Simulation setup and bake: rigid bodies, classic cloth presets, node cloth, colliders, then bake.
#[derive(clap::Args)]
struct SimSetupArgs {
    /// Set up rigid bodies (active and passive).
    #[arg(long)]
    rigid: bool,
    /// Active rigid bodies; default: selected meshes, else visible meshes.
    #[arg(long, num_args = 0..)]
    active: Vec<String>,
    /// Passive rigid bodies; default: selected meshes, else visible meshes.
    #[arg(long, num_args = 0..)]
    passive: Vec<String>,
    /// Collision shape: CONVEX_HULL, MESH, BOX, SPHERE, CAPSULE, CYLINDER, CONE, COMPOUND.
    #[arg(long, default_value = "CONVEX_HULL", value_parser = clap::builder::PossibleValuesParser::new(["CONVEX_HULL", "MESH", "BOX", "SPHERE", "CAPSULE", "CYLINDER", "CONE", "COMPOUND"]))]
    shape: String,
    /// Active body density in kg/m^3 (wood 500, concrete 2400, steel 7850).
    #[arg(long, default_value_t = 500.0)]
    density: f64,
    #[arg(long, default_value_t = 0.5)]
    friction: f64,
    #[arg(long, default_value_t = 0.1)]
    bounce: f64,
    /// Mesh to make classic cloth.
    #[arg(long)]
    cloth: Option<String>,
    /// Classic cloth preset: cotton, denim, leather, rubber, silk.
    #[arg(long, default_value = "cotton", value_parser = clap::builder::PossibleValuesParser::new(["cotton", "denim", "leather", "rubber", "silk"]))]
    preset: String,
    /// Vertex group whose weight-1 vertices are pinned.
    #[arg(long)]
    pin: Option<String>,
    /// Collider objects.
    #[arg(long, num_args = 0..)]
    colliders: Vec<String>,
    /// Mesh to make node-based cloth (Blender 5.2+ asset).
    #[arg(long)]
    gn_cloth: Option<String>,
    /// Node cloth inputs as Name=value; a leading @ binds an attribute.
    #[arg(long = "set", num_args = 0..)]
    set: Vec<String>,
    /// Frame range START END.
    #[arg(long, num_args = 2)]
    frames: Vec<i64>,
    /// Bake the simulation frame by frame.
    #[arg(long)]
    bake: bool,
    /// Convert baked active rigid bodies to keyframes (for export).
    #[arg(long)]
    to_keys: bool,
    /// Save the .blend after setup and bake.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to set up (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Toon/cel look: banded shading, shadow tint, rim, outlines, smooth normals, Line Art; reversible.
#[derive(clap::Args)]
struct ToonSetupArgs {
    /// Objects to style; default: selected meshes, else all meshes.
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    /// Shading bands: 2 or 3.
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=3))]
    bands: u8,
    /// sRGB shadow multiplier (R G B).
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.6, 0.55, 0.75])]
    shadow_tint: Vec<f64>,
    #[arg(long, default_value_t = 0.0)]
    threshold: f64,
    #[arg(long, default_value_t = 0.02)]
    softness: f64,
    #[arg(long, default_value_t = 0.0)]
    rim: f64,
    #[arg(long, default_value_t = 0.0)]
    spec: f64,
    /// key: N.L against one sun through drivers; scene: EEVEE Shader to RGB.
    #[arg(long, value_enum, default_value = "key")]
    lighting: toon_setup::Lighting,
    /// Sun object for key lighting (default: first sun, created if missing).
    #[arg(long)]
    light: Option<String>,
    /// Outline width in metres; 0 disables outlines.
    #[arg(long, default_value_t = 0.004)]
    outline: f64,
    /// sRGB outline and Line Art colour (R G B).
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.05, 0.04, 0.06])]
    outline_color: Vec<f64>,
    /// Vertex group scaling the outline width.
    #[arg(long)]
    outline_group: Option<String>,
    /// Smoothed outline normals into NPR_OutlineNormal (needs a UV map).
    #[arg(long)]
    smooth_normals: bool,
    /// Grease Pencil Line Art pass.
    #[arg(long)]
    line_art: bool,
    #[arg(long, default_value_t = 0.002)]
    line_radius: f64,
    /// Restore materials, slots, modifiers and view transform instead of applying the look.
    #[arg(long)]
    remove: bool,
    /// Save the .blend after the run.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to style (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Automatic camera solve from footage in a live Blender session (blender-mcp or the UI): features
/// tracked from both ends, low-quality tracks dropped, solved, then the 3D scene is set up.
#[derive(clap::Args)]
struct TrackCameraArgs {
    /// Footage path; `//` is relative to the open .blend.
    #[arg(long)]
    clip: String,
    /// Focal length in mm; default: refined by the solver.
    #[arg(long)]
    focal: Option<f64>,
    /// Sensor width in mm.
    #[arg(long)]
    sensor: Option<f64>,
    /// Feature detection threshold.
    #[arg(long, default_value_t = 0.3)]
    threshold: f64,
    /// Minimum feature distance in px.
    #[arg(long, default_value_t = 60)]
    min_distance: i64,
    /// Drop tracks shorter than this many frames.
    #[arg(long, default_value_t = 10)]
    min_frames: i64,
    /// Second-pass track error limit in px.
    #[arg(long, default_value_t = 2.0)]
    max_error: f64,
    /// Rotation-only solve for nodal pans.
    #[arg(long)]
    tripod: bool,
    /// Skip the 3D scene setup.
    #[arg(long)]
    no_scene: bool,
    /// Print the Blender-side program for a live session (blender-mcp) instead of running it.
    #[arg(long)]
    print_program: bool,
}

/// Video Sequencer edit: movies, image sequences and stills in order, crossfades, a title card, a
/// music bed with fade-out; `--out` with `.mp4`/`.mov`/`.mkv` sets H.264/AAC, else PNG frames.
#[derive(clap::Args)]
struct VseEditArgs {
    /// Clips in order: movie, image, folder of frames, or a `#` frame pattern.
    #[arg(long, required = true, num_args = 1..)]
    clips: Vec<String>,
    /// Frames per second.
    #[arg(long, default_value_t = 30)]
    fps: i64,
    /// Render width and height in px.
    #[arg(long, num_args = 2, value_names = ["W", "H"], default_values_t = [1920_i64, 1080])]
    resolution: Vec<i64>,
    /// Crossfade length in frames (0 = hard cuts).
    #[arg(long, default_value_t = 12)]
    crossfade: i64,
    /// Seconds a still image is held.
    #[arg(long, default_value_t = 3.0)]
    still_seconds: f64,
    /// Title card text (lower third).
    #[arg(long)]
    title: Option<String>,
    /// Title card length in seconds.
    #[arg(long, default_value_t = 3.0)]
    title_seconds: f64,
    /// Music file laid under the edit.
    #[arg(long)]
    audio: Option<String>,
    /// Music fade-out length in seconds.
    #[arg(long, default_value_t = 1.0)]
    audio_fade: f64,
    /// Output path: .mp4/.mov/.mkv = H.264 video, else PNG frames path.
    #[arg(long)]
    out: Option<String>,
    /// Render the animation to `--out`.
    #[arg(long)]
    render: bool,
    /// Scene that holds the edit.
    #[arg(long, default_value = "Edit")]
    scene: String,
    /// Save the .blend after building the edit.
    #[arg(long)]
    save: Option<String>,
    /// Open .blend to add the edit to (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Batch over files: `report` inventories, `convert` re-exports (one Blender process), `run`
/// runs a subcommand once per `.blend` after `--`.
#[derive(clap::Args)]
struct BatchProcessArgs {
    /// Folders, paths or globs (`*`, `?`, `**`) to process.
    #[arg(long = "in", required = true, num_args = 1..)]
    inputs: Vec<String>,
    /// report | convert | run.
    #[arg(long, value_enum, default_value_t = batch_process::Op::Report)]
    op: batch_process::Op,
    /// convert: target format.
    #[arg(long, value_enum, default_value_t = batch_process::Target::Glb)]
    to: batch_process::Target,
    /// convert: output folder (default: beside each source file).
    #[arg(long)]
    out: Option<String>,
    /// convert: exporter option `key=value`; true/false (any case) become booleans.
    #[arg(long, num_args = 0..)]
    set: Vec<String>,
    /// Process only shard i of n (`i/n`) for parallel runs.
    #[arg(long)]
    shard: Option<String>,
    /// run: the subcommand and its arguments, after `--`; each `.blend` is appended as `--blend`.
    #[arg(last = true)]
    child: Vec<String>,
}

#[derive(clap::Args)]
struct RenderBatchArgs {
    /// Render engine id: CYCLES, BLENDER_EEVEE or BLENDER_WORKBENCH (default: scene engine).
    #[arg(long)]
    engine: Option<String>,
    /// Quality preset.
    #[arg(long, value_enum, default_value_t = render_batch::Preset::Preview)]
    preset: render_batch::Preset,
    /// Resolution as X Y.
    #[arg(long, num_args = 2, value_names = ["X", "Y"])]
    res: Option<Vec<i64>>,
    /// Resolution percentage override.
    #[arg(long)]
    percent: Option<i64>,
    /// Sample count override.
    #[arg(long)]
    samples: Option<i64>,
    /// Output path; `####` becomes the frame number; `//` is blend-relative.
    #[arg(long, default_value = "//render/####")]
    out: String,
    /// Output format.
    #[arg(long, value_enum, default_value_t = Format::Png)]
    format: Format,
    /// Frames: `1-120` or `1,12,24` (default: current frame).
    #[arg(long)]
    frames: Option<String>,
    /// Camera object names (default: scene camera).
    #[arg(long, num_args = 0..)]
    cameras: Vec<String>,
    /// View transform, e.g. AgX, "Khronos PBR Neutral", Standard.
    #[arg(long)]
    view: Option<String>,
    /// Look name, e.g. "AgX - Punchy".
    #[arg(long)]
    look: Option<String>,
    /// Force transparent film on.
    #[arg(long, conflicts_with = "opaque")]
    transparent: bool,
    /// Force transparent film off.
    #[arg(long)]
    opaque: bool,
    /// Cycles device: GPU or CPU.
    #[arg(long, value_enum, default_value_t = Device::Gpu)]
    device: Device,
    /// Open .blend to render (default: Blender's empty scene).
    #[arg(long)]
    blend: Option<PathBuf>,
}

/// Prints the JSON result line; failures are reported as `{"ok": false, "error": ...}`.
fn print_result(result: Result<Value>) -> ExitCode {
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("{}", json!({"ok": false, "error": format!("{e:#}")}));
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::ExportAsset(a) => {
            let req = Request {
                preset: a.preset,
                objects: a.objects,
                collection: a.collection,
                out: a.out,
                batch: a.batch,
                no_anim: a.no_anim,
                draco: a.draco,
                set: a.set,
            };
            print_result(export_asset::run(&req, a.blend.as_deref()))
        }
        Cmd::MakeLods(a) => {
            let opts = LodOptions {
                objects: a.objects,
                ratios: a.ratios,
                symmetry: a.symmetry,
                cleanup: a.cleanup,
                rename: a.rename,
                collection: a.collection,
                save: a.save,
            };
            print_result(make_lods::run(&opts, a.blend.as_deref()))
        }
        Cmd::MeshStats(a) => print_result(mesh_stats::run(
            &a.objects,
            a.budget.as_deref(),
            a.blend.as_deref(),
        )),
        Cmd::ShapeKeys(a) => print_result(shapekeys::run(
            &shapekeys::Options {
                mesh: a.mesh,
                create: a.create,
                split: a.split,
                mirror: a.mirror,
                report: a.report,
                drivers: a.drivers,
                falloff: a.falloff,
                style: a.style,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::AutoRetopo(a) => print_result(retopo_uv::run_retopo(
            &retopo_uv::RetopoOptions {
                objects: a.objects,
                method: a.method,
                tris: a.tris,
                voxel: a.voxel,
                symmetry: a.symmetry,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::TexelDensity(a) => print_result(retopo_uv::run_texel(
            &retopo_uv::TexelOptions {
                objects: a.objects,
                res: a.res,
                set: a.set,
                margin_px: a.margin_px,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::UvPack(a) => print_result(retopo_uv::run_uv(
            &retopo_uv::UvOptions {
                objects: a.objects,
                method: a.method,
                angle: a.angle,
                seams_from_sharp: a.seams_from_sharp,
                res: a.res,
                margin_px: a.margin_px,
                lightmap: a.lightmap,
                shape: a.shape,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::GeometryNodes(a) => print_result(geometry_nodes::run(
            &geometry_nodes::Options {
                spec: a.spec,
                apply: a.apply,
                set: a.set,
                describe: a.describe,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::HairGrooming(a) => print_result(hair_grooming::run(
            &hair_grooming::Options {
                surface: a.surface,
                cards: a.cards,
                mask: a.mask,
                density: a.density,
                children: a.children,
                viewport: a.viewport,
                length: a.length,
                points: a.points,
                clump: a.clump,
                curl: a.curl,
                droop: a.droop,
                noise: a.noise,
                radius: a.radius,
                melanin: a.melanin,
                redness: a.redness,
                roughness: a.roughness,
                seed: a.seed,
                name: a.name,
                card_count: a.card_count,
                card_width: a.card_width,
                atlas_columns: a.atlas_columns,
                atlas_res: a.atlas_res,
                out: a.out,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::ApplyStack(a) => print_result(hardsurface_stack::run(
            &hardsurface_stack::Options {
                objects: a.objects,
                preset: a.preset,
                width: a.width,
                segments: a.segments,
                angle: a.angle,
                cutters: a.cutters,
                solver: a.solver,
                operation: a.operation,
                triangulate: a.triangulate,
                apply: a.apply,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::Sculpt(a) => print_result(
            a.ops
                .iter()
                .map(|raw| sculpt_ops::Op::parse(raw))
                .collect::<anyhow::Result<Vec<_>>>()
                .and_then(|ops| {
                    sculpt_ops::run(
                        &sculpt_ops::Options {
                            objects: a.objects,
                            ops,
                            save: a.save,
                        },
                        a.blend.as_deref(),
                    )
                }),
        ),
        Cmd::SceneAudit(a) => print_result(
            a.fix
                .iter()
                .map(|f| scene_audit::Fix::parse(f))
                .collect::<anyhow::Result<Vec<_>>>()
                .and_then(|fix| {
                    scene_audit::run(
                        &scene_audit::Options {
                            objects: a.objects,
                            fix,
                            save: a.save,
                        },
                        a.blend.as_deref(),
                    )
                }),
        ),
        Cmd::Decal(a) => print_result(decal::run(&decal::Options {
            target: a.target,
            at: [a.at[0], a.at[1], a.at[2]],
            image: a.image,
            color: [a.color[0], a.color[1], a.color[2]],
            size: a.size,
            rotation: a.rotation,
            offset: a.offset,
            subdiv: a.subdiv,
            name: a.name,
            save: a.save,
            blend: a.blend,
        })),
        Cmd::SmartMaterial(a) => print_result(smart_material::run(&smart_material::Options {
            objects: a.objects,
            wear: a.wear,
            grime: a.grime,
            dust: a.dust,
            rust: a.rust,
            breakup: a.breakup,
            scale: a.scale,
            edge_width: a.edge_width,
            gain: a.gain,
            under_color: [a.under_color[0], a.under_color[1], a.under_color[2]],
            under_metallic: a.under_metallic,
            under_roughness: a.under_roughness,
            grime_color: [a.grime_color[0], a.grime_color[1], a.grime_color[2]],
            dust_color: [a.dust_color[0], a.dust_color[1], a.dust_color[2]],
            curvature_map: a.curvature_map,
            ao_map: a.ao_map,
            uv: a.uv,
            remove: a.remove,
            save: a.save,
            blend: a.blend,
        })),
        Cmd::SimSetup(a) => print_result(sim_setup::Preset::parse(&a.preset).and_then(|preset| {
            let set = a
                .set
                .iter()
                .map(|raw| sim_setup::parse_set(raw))
                .collect::<anyhow::Result<Vec<_>>>()?;
            sim_setup::run(
                &sim_setup::Options {
                    rigid: a.rigid,
                    active: a.active,
                    passive: a.passive,
                    shape: a.shape,
                    density: a.density,
                    friction: a.friction,
                    bounce: a.bounce,
                    cloth: a.cloth,
                    preset,
                    pin: a.pin,
                    colliders: a.colliders,
                    gn_cloth: a.gn_cloth,
                    set,
                    frames: match a.frames[..] {
                        [lo, hi] => Some((lo, hi)),
                        _ => None,
                    },
                    bake: a.bake,
                    to_keys: a.to_keys,
                    save: a.save,
                },
                a.blend.as_deref(),
            )
        })),
        Cmd::ToonSetup(a) => print_result(
            <[f64; 3]>::try_from(a.shadow_tint.as_slice())
                .map_err(|_| anyhow::anyhow!("--shadow-tint takes 3 values"))
                .and_then(|shadow_tint| {
                    <[f64; 3]>::try_from(a.outline_color.as_slice())
                        .map_err(|_| anyhow::anyhow!("--outline-color takes 3 values"))
                        .and_then(|outline_color| {
                            toon_setup::run(
                                &toon_setup::Options {
                                    objects: a.objects,
                                    bands: a.bands,
                                    shadow_tint,
                                    threshold: a.threshold,
                                    softness: a.softness,
                                    rim: a.rim,
                                    spec: a.spec,
                                    lighting: a.lighting,
                                    light: a.light,
                                    outline: a.outline,
                                    outline_color,
                                    outline_group: a.outline_group,
                                    smooth_normals: a.smooth_normals,
                                    line_art: a.line_art,
                                    line_radius: a.line_radius,
                                    remove: a.remove,
                                    save: a.save,
                                },
                                a.blend.as_deref(),
                            )
                        })
                }),
        ),
        Cmd::TrackCamera(a) => {
            let opts = track_camera::Options {
                clip: a.clip,
                focal: a.focal,
                sensor: a.sensor,
                threshold: a.threshold,
                min_distance: a.min_distance,
                min_frames: a.min_frames,
                max_error: a.max_error,
                tripod: a.tripod,
                setup_scene: !a.no_scene,
            };
            if a.print_program {
                match track_camera::live_source(&opts) {
                    Ok(src) => {
                        println!("{src}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => print_result(Err(e)),
                }
            } else {
                print_result(track_camera::run(&opts))
            }
        }
        Cmd::VseEdit(a) => print_result(vse_edit::run(
            &vse_edit::Options {
                clips: a.clips,
                fps: a.fps,
                resolution: (a.resolution[0], a.resolution[1]),
                crossfade: a.crossfade,
                still_seconds: a.still_seconds,
                title: a.title,
                title_seconds: a.title_seconds,
                audio: a.audio,
                audio_fade: a.audio_fade,
                out: a.out,
                render: a.render,
                scene: a.scene,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::Lightning(a) => print_result(lightning::run(
            &lightning::Options {
                flashes: a.flashes,
                frames: a.frames,
                strokes: a.strokes,
                at: a.at.and_then(|v| match v[..] {
                    [x, y] => Some((x, y)),
                    _ => None,
                }),
                distance: a.distance,
                height: a.height,
                strength: a.strength,
                bolt: !a.no_bolt,
                sky: !a.no_sky,
                seed: a.seed,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::Turntable(a) => print_result(turntable::run(
            &turntable::Options {
                objects: a.objects,
                rig: a.rig,
                hdri: a.hdri,
                hdri_strength: a.hdri_strength,
                frames: a.frames,
                lens: a.lens,
                backdrop: a.backdrop,
                elevation: a.elevation,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::PbrMaterial(a) => print_result(pbr_materials::run(
            &pbr_materials::Options {
                name: a.name,
                textures: a.textures,
                preset: a.preset,
                color: a.color.map(|c| [c[0], c[1], c[2]]),
                objects: a.objects,
                tile: a.tile,
                alpha: a.alpha,
                displacement: a.displacement,
                dx_normal: a.dx_normal,
                save: a.save,
            },
            a.blend.as_deref(),
        )),
        Cmd::RenderBatch(a) => print_result(render_batch::run(
            &RenderOptions {
                engine: a.engine,
                preset: a.preset,
                res: a.res.map(|v| (v[0], v[1])),
                percent: a.percent,
                samples: a.samples,
                out: a.out,
                format: a.format,
                frames: a.frames,
                cameras: a.cameras,
                view: a.view,
                look: a.look,
                transparent: match (a.transparent, a.opaque) {
                    (true, _) => Some(true),
                    (_, true) => Some(false),
                    _ => None,
                },
                device: a.device,
            },
            a.blend.as_deref(),
        )),
        Cmd::BatchProcess(a) => print_result(batch_process::run(&batch_process::Options {
            inputs: a.inputs,
            op: a.op,
            to: a.to,
            out: a.out,
            set: a.set,
            shard: a.shard,
            child: a.child,
        })),
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn decal_without_at_is_a_parse_error_not_a_panic() -> anyhow::Result<()> {
        let err = Cli::try_parse_from(["bst", "decal", "--target", "Wall"])
            .err()
            .ok_or_else(|| anyhow::anyhow!("missing --at must be rejected by the parser"))?;
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        Ok(())
    }

    #[test]
    fn decal_at_needs_exactly_three_values() {
        assert!(
            Cli::try_parse_from(["bst", "decal", "--target", "Wall", "--at", "1", "2"]).is_err()
        );
        assert!(
            Cli::try_parse_from(["bst", "decal", "--target", "Wall", "--at", "1", "2", "3"])
                .is_ok()
        );
    }

    fn parse(args: &[&str]) -> Result<Cmd, clap::Error> {
        Cli::try_parse_from(std::iter::once("blender-tools-b").chain(args.iter().copied()))
            .map(|c| c.cmd)
    }

    #[test]
    fn lightning_frames_takes_zero_or_more_values() -> anyhow::Result<()> {
        match parse(&["lightning", "--frames"])? {
            Cmd::Lightning(a) => assert!(a.frames.is_empty()),
            _ => anyhow::bail!("not lightning"),
        }
        match parse(&["lightning", "--frames", "40", "90"])? {
            Cmd::Lightning(a) => assert_eq!(a.frames, vec![40, 90]),
            _ => anyhow::bail!("not lightning"),
        }
        Ok(())
    }

    #[test]
    fn sculpt_flag_is_plural_ops() -> anyhow::Result<()> {
        match parse(&["sculpt", "--ops", "remesh=0.1", "apply"])? {
            Cmd::Sculpt(a) => assert_eq!(a.ops, vec!["remesh=0.1", "apply"]),
            _ => anyhow::bail!("not sculpt"),
        }
        assert!(parse(&["sculpt", "--op", "apply"]).is_err());
        Ok(())
    }

    #[test]
    fn geometry_nodes_describe_takes_zero_or_more_values() {
        assert!(
            matches!(parse(&["geometry-nodes", "--describe"]), Ok(Cmd::GeometryNodes(a)) if a.describe.is_empty())
        );
    }

    #[test]
    fn render_batch_cameras_zero_or_more_and_device_names_are_upper_case() {
        assert!(
            matches!(parse(&["render-batch", "--cameras", "--device", "GPU"]), Ok(Cmd::RenderBatch(a)) if a.cameras.is_empty())
        );
        assert!(parse(&["render-batch", "--device", "gpu"]).is_err());
        assert!(parse(&["render-batch", "--device", "CPU"]).is_ok());
    }

    #[test]
    fn apply_stack_solver_and_operation_use_blender_enum_names() {
        assert!(
            parse(&[
                "apply-stack",
                "--solver",
                "MANIFOLD",
                "--operation",
                "UNION"
            ])
            .is_ok()
        );
        assert!(parse(&["apply-stack", "--solver", "manifold"]).is_err());
        assert!(parse(&["apply-stack", "--operation", "difference"]).is_err());
    }

    #[test]
    fn scene_audit_fix_accepts_only_its_choices() {
        assert!(
            matches!(parse(&["scene-audit", "--fix", "purge", "paths"]), Ok(Cmd::SceneAudit(a)) if a.fix.len() == 2)
        );
        assert!(parse(&["scene-audit", "--fix", "bogus"]).is_err());
    }

    #[test]
    fn sim_setup_shape_and_preset_are_choices() {
        assert!(parse(&["sim-setup", "--shape", "BOX", "--preset", "silk"]).is_ok());
        assert!(parse(&["sim-setup", "--shape", "box"]).is_err());
        assert!(parse(&["sim-setup", "--preset", "wool"]).is_err());
    }

    #[test]
    fn batch_process_op_choices_match_original() {
        assert!(parse(&["batch-process", "--in", "a.blend", "--op", "script"]).is_ok());
        assert!(parse(&["batch-process", "--in", "a.blend", "--op", "run"]).is_err());
        assert!(
            parse(&["batch-process", "--op", "report"]).is_err(),
            "--in is required"
        );
    }
}
