mod model;
mod process;
mod worker;

use std::env;
use std::process::ExitCode;
use std::time::Duration;

use crate::worker::{Worker, log};

const TICK: Duration = Duration::from_secs(300);
const USAGE: &str = "usage: node scripts/velvet-merge.ts merge [--once]";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().is_none_or(|command| command != "merge") {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let once = args.next().is_some_and(|flag| flag == "--once");
    let worker = match Worker::from_env() {
        Ok(worker) => worker,
        Err(error) => {
            log(format_args!("{}", pass_failure(&error)));
            return ExitCode::FAILURE;
        }
    };
    let mut state = worker.load_state().await;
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

fn pass_failure(error: &anyhow::Error) -> String {
    if error.downcast_ref::<worker::FetchFailure>().is_some() {
        format!("pass failed: {error:#}")
    } else {
        format!("pass failed: Error: {error:#}")
    }
}

fn once_exit_code(success: bool) -> u8 {
    u8::from(!success)
}

#[cfg(test)]
mod error_recording_tests {
    use super::{USAGE, once_exit_code, pass_failure};

    #[test]
    fn approved_cards_http_failure_matches_node_recording() -> Result<(), Box<dyn std::error::Error>>
    {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        let expected = cases["merge_http_503"]["message"]
            .as_str()
            .ok_or_else(|| std::io::Error::other("recorded message"))?
            .to_owned();
        let error = anyhow::anyhow!(expected.clone());
        assert_eq!(
            pass_failure(&error),
            format!("pass failed: Error: {expected}")
        );
        assert_eq!(
            USAGE,
            cases["usage"]["merge"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("recorded usage"))?
        );
        assert_eq!(
            Some(u64::from(once_exit_code(false))),
            cases["merge_http_503"]["exit"].as_u64()
        );
        assert_eq!(Some(2), cases["usage"]["exit"].as_u64());
        Ok(())
    }

    #[test]
    fn fetch_failure_matches_node_recording() -> Result<(), Box<dyn std::error::Error>> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        let error = anyhow::Error::new(crate::worker::FetchFailure);
        assert_eq!(
            pass_failure(&error),
            cases["merge_fetch_failure"]["message"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("recorded fetch failure"))?
        );
        assert_eq!(
            Some(u64::from(once_exit_code(false))),
            cases["merge_fetch_failure"]["exit"].as_u64()
        );
        Ok(())
    }
}
