//! `blender-tools`: native CLI for the Blender Factory skills. Launches headless Blender with
//! generated Blender-side programs and judges their measurements natively.

use anyhow::Result;
use blender_skill_tools::{
    addon, addon::AddonArgs, bake_action, bake_action::BakeArgs, bind, bind::BindArgs, env,
    garment, garment::GarmentArgs, kit, kit::KitArgs, loop_check, loop_check::LoopArgs, qa,
    qa::QaArgs, retarget, retarget::RetargetArgs, review, review::ReviewArgs, rig_check,
    rig_check::RigCheckArgs, rigify_build, rigify_build::RigifyBuildArgs, runner, scatter,
    scatter::ScatterArgs, stress_poses, stress_poses::StressPosesArgs, terrain,
    terrain::TerrainArgs,
};
use clap::{Parser, Subcommand};
use serde_json::Value;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "blender-tools",
    about = "Run Blender skill operations headless and print one JSON result."
)]
struct Cli {
    /// Open this .blend before running.
    #[arg(long, global = true)]
    blend: Option<PathBuf>,
    /// Keep the user's Blender preferences (default: factory startup).
    #[arg(long, global = true)]
    user_prefs: bool,
    /// Print the Blender-side program an operation would run, instead of running it (no Blender needed).
    #[arg(long, global = true)]
    print_program: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the Blender executable that would be used.
    Which,
    /// Run a free-form Python expression in Blender and print its stdout.
    Expr {
        /// Python source passed to Blender's --python-expr.
        code: String,
    },
    /// Blender version, engines, GPU, add-ons, units and scene stats.
    EnvReport,
    /// Build or check game clothing on a body.
    Garment(GarmentArgs),
    /// Write a Blender 4.2+ extension skeleton (manifest, package, operator, panel, preferences).
    AddonTemplate(AddonArgs),
    /// Validate modular kit pieces so they snap together.
    KitCheck(KitArgs),
    /// Bake control-rig clips onto an export skeleton, list actions, or unmute constraints.
    BakeAction(BakeArgs),
    /// Check that a cycle loops (end pose, seam speed); --fix keys the first frame onto the last.
    LoopCheck(LoopArgs),
    /// Skin meshes to an armature (auto, proxy, envelope or group-only), then clean weights for export.
    BindMesh(BindArgs),
    /// Check mesh/asset QA: z-fighting, detached parts, normals, topology, UVs, weights, materials.
    QaCheck(QaArgs),
    /// Retarget an animated source rig onto a target rig as a new constraint-free action.
    Retarget(RetargetArgs),
    /// Render multi-angle Workbench views (solid, random, wire, material) into one contact sheet.
    ReviewShots(ReviewArgs),
    /// Validate a skeleton and its skinned meshes for export; optional safe fixes.
    RigCheck(RigCheckArgs),
    /// Key a QA_Stress action of extreme poses to review deformation (or clear it).
    StressPoses(StressPosesArgs),
    /// Add/fit a Rigify metarig, generate the control rig and build an engine game skeleton.
    RigifyBuild(RigifyBuildArgs),
    /// Game-ready terrain from noise or a heightmap, with erosion, terraces, a play area and engine exports.
    Terrain(TerrainArgs),
    /// Biome scatter: Poisson instances of a collection on a surface, filtered by slope, height and mask.
    Scatter(ScatterArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    runner::PRINT_PROGRAM.store(cli.print_program, std::sync::atomic::Ordering::Relaxed);
    match dispatch(&cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) if e.downcast_ref::<runner::ProgramPrinted>().is_some() => ExitCode::SUCCESS,
        Err(e) => {
            println!(
                "{}",
                serde_json::json!({"ok": false, "error": format!("{e:#}")})
            );
            ExitCode::from(1)
        }
    }
}

/// Runs the command. `Ok(false)` when the result reports `ok: false`.
fn dispatch(cli: &Cli) -> Result<bool> {
    let blend = cli.blend.as_deref();
    // `--print-program` needs no Blender install: the program is only printed.
    let exe = if cli.print_program {
        PathBuf::new()
    } else {
        runner::locate()?
    };
    match &cli.cmd {
        Cmd::Which => {
            println!("{}", exe.display());
            Ok(true)
        }
        Cmd::Expr { code } => {
            print!("{}", runner::run_expr(&exe, blend, cli.user_prefs, code)?);
            Ok(true)
        }
        Cmd::EnvReport => emit(env::run(&exe, blend, cli.user_prefs)?),
        Cmd::Garment(args) => emit(garment::run(&exe, blend, cli.user_prefs, args)?),
        Cmd::AddonTemplate(args) => emit(addon::run(args)?),
        Cmd::KitCheck(args) => emit(kit::run(&exe, blend, cli.user_prefs, args)?),
        Cmd::BakeAction(args) => emit(bake_action::run(&exe, blend, cli.user_prefs, args)?),
        Cmd::LoopCheck(args) => emit(loop_check::run(&exe, blend, cli.user_prefs, args)?),
        Cmd::QaCheck(args) => {
            args.validate()?;
            emit(qa::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::BindMesh(args) => {
            args.validate()?;
            emit(bind::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::RigCheck(args) => {
            args.validate()?;
            emit(rig_check::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::StressPoses(args) => {
            args.validate()?;
            emit(stress_poses::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::RigifyBuild(args) => {
            args.validate()?;
            emit(rigify_build::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::Terrain(args) => {
            args.validate()?;
            emit(terrain::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::Scatter(args) => {
            args.validate()?;
            emit(scatter::run(&exe, blend, cli.user_prefs, args)?)
        }
        Cmd::Retarget(args) => emit(retarget::run(&exe, blend, cli.user_prefs, args)?),
        Cmd::ReviewShots(args) => {
            args.validate()?;
            emit(review::run(&exe, blend, cli.user_prefs, args)?)
        }
    }
}

fn emit(value: Value) -> Result<bool> {
    let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(true);
    println!("{}", serde_json::to_string(&value)?);
    Ok(ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn parse(args: &[&str]) -> Option<Cli> {
        Cli::try_parse_from(args).ok()
    }

    #[test]
    fn cli_parses_global_flags_before_subcommand() {
        let cli = parse(&[
            "blender-tools",
            "--blend",
            "f.blend",
            "--user-prefs",
            "env-report",
        ]);
        assert!(cli.is_some_and(|c| {
            c.user_prefs
                && c.blend.as_deref() == Some(Path::new("f.blend"))
                && matches!(c.cmd, Cmd::EnvReport)
        }));
    }

    #[test]
    fn kit_check_rejects_non_positive_grid() {
        let cli = parse(&["blender-tools", "kit-check", "--grid", "0"]);
        assert!(
            cli.is_some_and(|c| matches!(c.cmd, Cmd::KitCheck(ref a) if a.validate().is_err()))
        );
    }
}
