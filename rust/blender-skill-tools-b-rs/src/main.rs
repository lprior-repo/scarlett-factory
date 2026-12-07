//! `blender-tools-b`: native entry points for the group-B Blender skill helpers.
//!
//! Blender-side work is emitted as Python at runtime by [`py`] and run headless by [`blender`];
//! no Python source is stored on disk.

mod blender;
mod helpers;
mod py;
mod skills;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::json;

use skills::export_asset::{self, Preset, Request};

#[derive(Parser)]
#[command(name = "blender-tools-b", about = "Native Blender skill helpers (group B)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Export objects/collections with an engine preset, then verify the files.
    ExportAsset(ExportAssetArgs),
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
            match export_asset::run(&req, a.blend.as_deref()) {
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
    }
}
