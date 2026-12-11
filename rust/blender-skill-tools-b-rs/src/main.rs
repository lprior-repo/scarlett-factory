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
    ExportAsset(ExportAssetArgs),
    MeshStats(MeshStatsArgs),
    MakeLods(MakeLodsArgs),
    ShapeKeys(ShapeKeysArgs),
    AutoRetopo(AutoRetopoArgs),
    TexelDensity(TexelDensityArgs),
    UvPack(UvPackArgs),
    GeometryNodes(GeometryNodesArgs),
    HairGrooming(HairGroomingArgs),
    ApplyStack(ApplyStackArgs),
    Turntable(TurntableArgs),
    Sculpt(SculptArgs),
    PbrMaterial(PbrMaterialArgs),
    BatchProcess(BatchProcessArgs),
    RenderBatch(RenderBatchArgs),
    SceneAudit(SceneAuditArgs),
    SimSetup(SimSetupArgs),
    ToonSetup(ToonSetupArgs),
    TrackCamera(TrackCameraArgs),
    VseEdit(VseEditArgs),
    Decal(DecalArgs),
    SmartMaterial(SmartMaterialArgs),

    Lightning(LightningArgs),
}

#[derive(clap::Args)]
struct ExportAssetArgs {
    #[arg(long)]
    blend: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "gltf")]
    preset: Preset,
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long)]
    collection: Option<String>,
    #[arg(long, default_value = "")]
    out: String,
    #[arg(long)]
    batch: bool,
    #[arg(long)]
    no_anim: bool,
    #[arg(long)]
    draco: bool,
    #[arg(long, num_args = 0..)]
    set: Vec<String>,
}

#[derive(clap::Args)]
struct TurntableArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, value_enum, default_value = "studio")]
    rig: turntable::Rig,
    #[arg(long)]
    hdri: Option<String>,
    #[arg(long, default_value_t = 1.0)]
    hdri_strength: f64,
    #[arg(long, default_value_t = 120)]
    frames: i64,
    #[arg(long, default_value_t = 85.0)]
    lens: f64,
    #[arg(long)]
    backdrop: bool,
    #[arg(long, default_value_t = 15.0)]
    elevation: f64,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct LightningArgs {
    #[arg(long, default_value_t = 2)]
    flashes: i64,
    #[arg(long, num_args = 0..)]
    frames: Vec<i64>,
    #[arg(long, default_value_t = 3)]
    strokes: i64,
    #[arg(long, num_args = 2, value_names = ["X", "Y"])]
    at: Option<Vec<f64>>,
    #[arg(long, default_value_t = 300.0)]
    distance: f64,
    #[arg(long, default_value_t = 450.0)]
    height: f64,
    #[arg(long, default_value_t = 1.0)]
    strength: f64,
    #[arg(long)]
    no_bolt: bool,
    #[arg(long)]
    no_sky: bool,
    #[arg(long, default_value_t = 0)]
    seed: i64,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct PbrMaterialArgs {
    #[arg(long, default_value = "M_Material")]
    name: String,
    #[arg(long, num_args = 0..)]
    textures: Vec<String>,
    #[arg(long, value_enum)]
    preset: Option<pbr_materials::Preset>,
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"])]
    color: Option<Vec<f64>>,
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, default_value_t = 1.0)]
    tile: f64,
    #[arg(long, value_enum)]
    alpha: Option<pbr_materials::Alpha>,
    #[arg(long, value_enum, default_value = "bump")]
    displacement: pbr_materials::Displacement,
    #[arg(long)]
    dx_normal: bool,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct MakeLodsArgs {
    #[arg(long)]
    blend: Option<PathBuf>,
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, num_args = 0..)]
    ratios: Vec<f64>,
    #[arg(long)]
    symmetry: bool,
    #[arg(long)]
    cleanup: bool,
    #[arg(long)]
    rename: bool,
    #[arg(long)]
    collection: Option<String>,
    #[arg(long)]
    save: Option<String>,
}

#[derive(clap::Args)]
struct MeshStatsArgs {
    #[arg(long)]
    blend: Option<PathBuf>,
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(mesh_stats::BUDGET_NAMES))]
    budget: Option<String>,
}

#[derive(clap::Args)]
struct ShapeKeysArgs {
    #[arg(long)]
    mesh: String,
    #[arg(long, value_enum)]
    create: Option<shapekeys::Create>,
    #[arg(long)]
    split: Option<String>,
    #[arg(long)]
    mirror: Option<String>,
    #[arg(long)]
    report: bool,
    #[arg(long)]
    drivers: Option<String>,
    #[arg(long, default_value_t = 0.02)]
    falloff: f64,
    #[arg(long, value_enum, default_value = "arkit")]
    style: shapekeys::Style,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct AutoRetopoArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, value_enum, default_value = "quadriflow")]
    method: retopo_uv::Method,
    #[arg(long, default_value_t = 10000)]
    tris: i64,
    #[arg(long, default_value_t = 0.0)]
    voxel: f64,
    #[arg(long)]
    symmetry: bool,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct TexelDensityArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, default_value_t = 2048)]
    res: i64,
    #[arg(long)]
    set: Option<f64>,
    #[arg(long, default_value_t = 8)]
    margin_px: i64,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct UvPackArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, value_enum, default_value = "smart")]
    method: retopo_uv::UvMethod,
    #[arg(long, default_value_t = 66.0)]
    angle: f64,
    #[arg(long)]
    seams_from_sharp: Option<f64>,
    #[arg(long, default_value_t = 2048)]
    res: i64,
    #[arg(long, default_value_t = 8)]
    margin_px: i64,
    #[arg(long)]
    lightmap: bool,
    #[arg(long, value_enum, default_value = "AABB")]
    shape: retopo_uv::Shape,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct GeometryNodesArgs {
    #[arg(long)]
    spec: Option<PathBuf>,
    #[arg(long)]
    apply: Option<String>,
    #[arg(long = "set", num_args = 0..)]
    set: Vec<String>,
    #[arg(long, num_args = 0..)]
    describe: Vec<String>,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct HairGroomingArgs {
    #[arg(long)]
    surface: Option<String>,
    #[arg(long)]
    cards: Option<String>,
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
    #[arg(long, default_value = "//textures")]
    out: String,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct ApplyStackArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, value_enum, default_value = "midpoly")]
    preset: hardsurface_stack::Preset,
    #[arg(long)]
    width: Option<f64>,
    #[arg(long)]
    segments: Option<i64>,
    #[arg(long, default_value_t = 30.0)]
    angle: f64,
    #[arg(long, num_args = 0..)]
    cutters: Vec<String>,
    #[arg(long, value_enum, default_value = "EXACT")]
    solver: hardsurface_stack::Solver,
    #[arg(long, value_enum, default_value = "DIFFERENCE")]
    operation: hardsurface_stack::Operation,
    #[arg(long)]
    triangulate: bool,
    #[arg(long)]
    apply: bool,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct SculptArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, num_args = 0..)]
    ops: Vec<String>,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct SceneAuditArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, num_args = 0.., value_parser = clap::builder::PossibleValuesParser::new(["purge", "scale", "paths"]))]
    fix: Vec<String>,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct DecalArgs {
    #[arg(long)]
    target: String,
    #[arg(long, required = true, num_args = 3, value_names = ["X", "Y", "Z"], allow_hyphen_values = true)]
    at: Vec<f64>,
    #[arg(long)]
    image: Option<String>,
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.8, 0.8, 0.8])]
    color: Vec<f64>,
    #[arg(long, default_value_t = 0.5)]
    size: f64,
    #[arg(long, default_value_t = 0.0)]
    rotation: f64,
    #[arg(long, default_value_t = 0.002)]
    offset: f64,
    #[arg(long, default_value_t = 16)]
    subdiv: i64,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct SmartMaterialArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, default_value_t = 0.0)]
    wear: f64,
    #[arg(long, default_value_t = 0.0)]
    grime: f64,
    #[arg(long, default_value_t = 0.0)]
    dust: f64,
    #[arg(long, default_value_t = 0.0)]
    rust: f64,
    #[arg(long, default_value_t = 0.3)]
    breakup: f64,
    #[arg(long, default_value_t = 0.1)]
    scale: f64,
    #[arg(long, default_value_t = 0.02)]
    edge_width: f64,
    #[arg(long, default_value_t = 1.0)]
    gain: f64,
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.56, 0.57, 0.58])]
    under_color: Vec<f64>,
    #[arg(long, default_value_t = 1.0)]
    under_metallic: f64,
    #[arg(long, default_value_t = 0.35)]
    under_roughness: f64,
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.22, 0.19, 0.15])]
    grime_color: Vec<f64>,
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.71, 0.67, 0.6])]
    dust_color: Vec<f64>,
    #[arg(long)]
    curvature_map: Option<String>,
    #[arg(long)]
    ao_map: Option<String>,
    #[arg(long)]
    uv: Option<String>,
    #[arg(long)]
    remove: bool,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct SimSetupArgs {
    #[arg(long)]
    rigid: bool,
    #[arg(long, num_args = 0..)]
    active: Vec<String>,
    #[arg(long, num_args = 0..)]
    passive: Vec<String>,
    #[arg(long, default_value = "CONVEX_HULL", value_parser = clap::builder::PossibleValuesParser::new(["CONVEX_HULL", "MESH", "BOX", "SPHERE", "CAPSULE", "CYLINDER", "CONE", "COMPOUND"]))]
    shape: String,
    #[arg(long, default_value_t = 500.0)]
    density: f64,
    #[arg(long, default_value_t = 0.5)]
    friction: f64,
    #[arg(long, default_value_t = 0.1)]
    bounce: f64,
    #[arg(long)]
    cloth: Option<String>,
    #[arg(long, default_value = "cotton", value_parser = clap::builder::PossibleValuesParser::new(["cotton", "denim", "leather", "rubber", "silk"]))]
    preset: String,
    #[arg(long)]
    pin: Option<String>,
    #[arg(long, num_args = 0..)]
    colliders: Vec<String>,
    #[arg(long)]
    gn_cloth: Option<String>,
    #[arg(long = "set", num_args = 0..)]
    set: Vec<String>,
    #[arg(long, num_args = 2)]
    frames: Vec<i64>,
    #[arg(long)]
    bake: bool,
    #[arg(long)]
    to_keys: bool,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct ToonSetupArgs {
    #[arg(long, num_args = 0..)]
    objects: Vec<String>,
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=3))]
    bands: u8,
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
    #[arg(long, value_enum, default_value = "key")]
    lighting: toon_setup::Lighting,
    #[arg(long)]
    light: Option<String>,
    #[arg(long, default_value_t = 0.004)]
    outline: f64,
    #[arg(long, num_args = 3, value_names = ["R", "G", "B"], default_values_t = [0.05, 0.04, 0.06])]
    outline_color: Vec<f64>,
    #[arg(long)]
    outline_group: Option<String>,
    #[arg(long)]
    smooth_normals: bool,
    #[arg(long)]
    line_art: bool,
    #[arg(long, default_value_t = 0.002)]
    line_radius: f64,
    #[arg(long)]
    remove: bool,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct TrackCameraArgs {
    #[arg(long)]
    clip: String,
    #[arg(long)]
    focal: Option<f64>,
    #[arg(long)]
    sensor: Option<f64>,
    #[arg(long, default_value_t = 0.3)]
    threshold: f64,
    #[arg(long, default_value_t = 60)]
    min_distance: i64,
    #[arg(long, default_value_t = 10)]
    min_frames: i64,
    #[arg(long, default_value_t = 2.0)]
    max_error: f64,
    #[arg(long)]
    tripod: bool,
    #[arg(long)]
    no_scene: bool,
    #[arg(long)]
    print_program: bool,
}

#[derive(clap::Args)]
struct VseEditArgs {
    #[arg(long, required = true, num_args = 1..)]
    clips: Vec<String>,
    #[arg(long, default_value_t = 30)]
    fps: i64,
    #[arg(long, num_args = 2, value_names = ["W", "H"], default_values_t = [1920_i64, 1080])]
    resolution: Vec<i64>,
    #[arg(long, default_value_t = 12)]
    crossfade: i64,
    #[arg(long, default_value_t = 3.0)]
    still_seconds: f64,
    #[arg(long)]
    title: Option<String>,
    #[arg(long, default_value_t = 3.0)]
    title_seconds: f64,
    #[arg(long)]
    audio: Option<String>,
    #[arg(long, default_value_t = 1.0)]
    audio_fade: f64,
    #[arg(long)]
    out: Option<String>,
    #[arg(long)]
    render: bool,
    #[arg(long, default_value = "Edit")]
    scene: String,
    #[arg(long)]
    save: Option<String>,
    #[arg(long)]
    blend: Option<PathBuf>,
}

#[derive(clap::Args)]
struct BatchProcessArgs {
    #[arg(long = "in", required = true, num_args = 1..)]
    inputs: Vec<String>,
    #[arg(long, value_enum, default_value_t = batch_process::Op::Report)]
    op: batch_process::Op,
    #[arg(long, value_enum, default_value_t = batch_process::Target::Glb)]
    to: batch_process::Target,
    #[arg(long)]
    out: Option<String>,
    #[arg(long, num_args = 0..)]
    set: Vec<String>,
    #[arg(long)]
    shard: Option<String>,
    #[arg(last = true)]
    child: Vec<String>,
}

#[derive(clap::Args)]
struct RenderBatchArgs {
    #[arg(long)]
    engine: Option<String>,
    #[arg(long, value_enum, default_value_t = render_batch::Preset::Preview)]
    preset: render_batch::Preset,
    #[arg(long, num_args = 2, value_names = ["X", "Y"])]
    res: Option<Vec<i64>>,
    #[arg(long)]
    percent: Option<i64>,
    #[arg(long)]
    samples: Option<i64>,
    #[arg(long, default_value = "//render/####")]
    out: String,
    #[arg(long, value_enum, default_value_t = Format::Png)]
    format: Format,
    #[arg(long)]
    frames: Option<String>,
    #[arg(long, num_args = 0..)]
    cameras: Vec<String>,
    #[arg(long)]
    view: Option<String>,
    #[arg(long)]
    look: Option<String>,
    #[arg(long, conflicts_with = "opaque")]
    transparent: bool,
    #[arg(long)]
    opaque: bool,
    #[arg(long, value_enum, default_value_t = Device::Gpu)]
    device: Device,
    #[arg(long)]
    blend: Option<PathBuf>,
}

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
