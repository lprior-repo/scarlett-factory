use factory_ops_cli::{build_web, package_native};
use std::env;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let prog = args
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("factory-ops-cli");

    let Some(subcmd) = args.get(1).map(String::as_str) else {
        eprintln!("Usage: {prog} <build-web|package-native> [ARGS...]");
        return ExitCode::FAILURE;
    };

    match subcmd {
        "build-web" => build_web::cli_main(&format!("{prog} build-web"), &args[2..]),
        "package-native" => package_native::cli_main(&format!("{prog} package-native"), &args[2..]),
        "-h" | "--help" => {
            println!("Usage: {prog} <build-web|package-native> [ARGS...]");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("{prog}: unknown subcommand: {other}");
            ExitCode::FAILURE
        }
    }
}
