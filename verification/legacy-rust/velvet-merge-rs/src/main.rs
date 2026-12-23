mod config;
mod model;
mod pause;
mod process;
mod receipt;
mod worker;

 #[path = "../../velvet-cli.rs"]
mod cli;

use cli::{once_exit_code, pass_failure};
use std::process::ExitCode;
use std::time::Duration;

use crate::worker::{Worker, log};

const TICK: Duration = Duration::from_secs(300);
/// `EX_CONFIG` from sysexits. The service unit lists it in
/// `RestartPreventExitStatus`, because restarting cannot fix a configuration.
const EXIT_CONFIG: u8 = 78;
const USAGE: &str = "usage: node scripts/velvet-merge.ts merge [--once]";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let Some(once) = cli::run_once("merge", &args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let worker = match Worker::from_env().await {
        Ok(worker) => worker,
        Err(error) => {
            log(format_args!("configuration error, not starting: {error:#}"));
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    let mut state = match worker.load_state().await {
        Ok(state) => state,
        Err(error) => {
            log(format_args!("{}", pass_failure(&error)));
            return ExitCode::FAILURE;
        }
    };
    loop {
        let result = worker.pass(&mut state).await;
        if let Err(error) = &result {
            log(format_args!("{}", pass_failure(error)));
        }
        if once {
            return ExitCode::from(once_exit_code(result.is_ok()));
        }
        tokio::time::sleep(TICK).await;
    }
}
