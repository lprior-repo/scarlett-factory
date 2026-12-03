mod board;
mod effects;
mod model;
mod worker;

use std::env;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use effects::{Effects, log};

const TICK: Duration = Duration::from_secs(120);

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().is_none_or(|command| command != "feed") {
        eprintln!("usage: node scripts/velvet-factory.ts feed [--once]");
        return ExitCode::from(2);
    }
    let once = args.next().is_some_and(|flag| flag == "--once");
    let io = match Effects::from_env() {
        Ok(io) => io,
        Err(error) => {
            log(format_args!("pass failed: Error: {error:#}"));
            return ExitCode::FAILURE;
        }
    };
    let mut state = io.load();
    loop {
        let outcome = worker::run(&io, &mut state);
        if let Err(error) = &outcome {
            log(format_args!("pass failed: Error: {error:#}"));
        }
        if once {
            return if outcome.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        thread::sleep(TICK);
    }
}
