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
    #[arg(long, global = true)]
    blend: Option<PathBuf>,
    #[arg(long, global = true)]
    user_prefs: bool,
    #[arg(long, global = true)]
    print_program: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Which,
    Expr {
        code: String,
    },
    EnvReport,
    Garment(GarmentArgs),
    AddonTemplate(AddonArgs),
    KitCheck(KitArgs),
    BakeAction(BakeArgs),
    LoopCheck(LoopArgs),
    BindMesh(BindArgs),
    QaCheck(QaArgs),
    Retarget(RetargetArgs),
    ReviewShots(ReviewArgs),
    RigCheck(RigCheckArgs),
    StressPoses(StressPosesArgs),
    RigifyBuild(RigifyBuildArgs),
    Terrain(TerrainArgs),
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

fn dispatch(cli: &Cli) -> Result<bool> {
    let blend = cli.blend.as_deref();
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
