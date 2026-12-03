mod model;
mod process;
mod worker;

use std::env;
use std::process::ExitCode;
use std::time::Duration;

use crate::worker::{Worker, log};

const TICK: Duration = Duration::from_secs(300);

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().is_none_or(|command| command != "merge") {
        eprintln!("usage: node scripts/velvet-merge.ts merge [--once]");
        return ExitCode::from(2);
    }
    let once = args.next().is_some_and(|flag| flag == "--once");
    let worker = match Worker::from_env() {
        Ok(worker) => worker,
        Err(error) => {
            log(format_args!("pass failed: {error:#}"));
            return ExitCode::FAILURE;
        }
    };
    let mut state = worker.load_state().await;
    loop {
        let result = worker.pass(&mut state).await;
        if let Err(error) = &result {
            log(format_args!("pass failed: {error:#}"));
        }
        if once {
            return if result.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        tokio::time::sleep(TICK).await;
    }
}
