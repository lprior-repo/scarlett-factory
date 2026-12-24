#![forbid(unsafe_code)]

use std::process::ExitCode;

mod browser;
mod check_native_reads;
mod client;
mod native_api;
mod observability;
mod provider_registry;
mod review_telemetry;
mod run_queue_ui;
mod verification_ui;

const USAGE: &str = "Usage: native-smoke <check-native-reads|native-api|observability|provider-registry|review-telemetry|run-queue-ui|verification-ui> [options]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("FAIL {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some((command, args)) = args.split_first() else {
        return Err(USAGE.to_owned());
    };
    match command.as_str() {
        "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "check-native-reads" => check_native_reads::run(args),
        "native-api" => native_api::run(args),
        "observability" => observability::run(args),
        "provider-registry" => provider_registry::run(args),
        "review-telemetry" => review_telemetry::run(args),
        "run-queue-ui" => run_queue_ui::run(args),
        "verification-ui" => verification_ui::run(args),
        _ => Err(format!("unknown command {command:?}\n{USAGE}")),
    }
}
