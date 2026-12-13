mod board;
mod effects;
mod model;
mod worker;

#[path = "../../parity/velvet-cli.rs"]
mod cli;

use cli::{once_exit_code, pass_failure};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use effects::{Effects, log};

const TICK: Duration = Duration::from_secs(120);
const USAGE: &str = "usage: node scripts/velvet-factory.ts feed [--once]";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let Some(once) = cli::run_once("feed", &args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let io = match Effects::from_env() {
        Ok(io) => io,
        Err(error) => {
            log(format_args!("{}", pass_failure(&error)));
            return ExitCode::FAILURE;
        }
    };
    let mut state = io.load();
    loop {
        let outcome = worker::run(&io, &mut state);
        if let Err(error) = &outcome {
            log(format_args!("{}", pass_failure(error)));
        }
        if once {
            return ExitCode::from(once_exit_code(outcome.is_ok()));
        }
        thread::sleep(TICK);
    }
}
