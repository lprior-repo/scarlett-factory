mod all_replays;
mod case_runner;
mod manifest;
mod mutations;
mod native_checks;
mod native_http;
mod test_binary;
mod util;

use std::env;
use std::process::ExitCode;

use crate::util::{Result, RunnerError};

fn main() -> ExitCode {
    match dispatch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(err.code)
        }
    }
}

fn dispatch() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Err(RunnerError::usage("Missing subcommand."));
    };
    let rest = &args[1..];
    match cmd {
        "all-replays" => all_replays::run_outer(rest),
        "all-replays-inner" => all_replays::run_inner(),
        "native-checks" => native_checks::run_outer(rest),
        "native-checks-inner" => native_checks::run_inner(rest),
        "mutations" => mutations::run(rest),
        "test-binary" => test_binary::run(rest),
        "native-http" => native_http::run(rest),
        "run-case" => case_runner::run_case_cli(rest),
        "run-case-inner" => case_runner::run_case_inner(),
        "list-cases" => case_runner::list_cases(),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            Err(RunnerError::usage(format!("Unknown subcommand: {other}")))
        }
    }
}

fn print_usage() {
    eprintln!(
        "Usage: parity-runner <SUBCOMMAND> [ARGS...]\n\
         Subcommands:\n\
         \tall-replays LAB NATIVE_RUST_ANYTHING CANDIDATE DIOXUS_PUBLIC_DIR\n\
         \tnative-checks\n\
         \tmutations [--crate-dir DIR] [--list FILE] [FILTER]\n\
         \ttest-binary [--inner]\n\
         \tnative-http LAB NATIVE_RUST_ANYTHING FRONT_DOOR DIOXUS_PUBLIC_DIR\n\
         \trun-case CASE_ID --lab LAB --candidate BIN [--recorder BIN] [--ui-dist DIR] [--route-generator BIN]\n\
         \tlist-cases"
    );
}
