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
const USAGE: &str = "usage: node scripts/velvet-factory.ts feed [--once]";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().is_none_or(|command| command != "feed") {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let once = args.next().is_some_and(|flag| flag == "--once");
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

fn pass_failure(error: &anyhow::Error) -> String {
    if error.downcast_ref::<effects::FetchFailure>().is_some() {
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
    fn factory_http_failure_matches_node_recording() -> Result<(), Box<dyn std::error::Error>> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        let expected = cases["feeder_http_503"]["message"]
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
            cases["usage"]["feeder"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("recorded usage"))?
        );
        assert_eq!(
            Some(u64::from(once_exit_code(false))),
            cases["feeder_http_503"]["exit"].as_u64()
        );
        assert_eq!(Some(2), cases["usage"]["exit"].as_u64());
        Ok(())
    }

    #[test]
    fn fetch_failure_matches_node_recording() -> Result<(), Box<dyn std::error::Error>> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        let error = anyhow::Error::new(crate::effects::FetchFailure);
        assert_eq!(
            pass_failure(&error),
            cases["feeder_fetch_failure"]["message"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("recorded fetch failure"))?
        );
        assert_eq!(
            Some(u64::from(once_exit_code(false))),
            cases["feeder_fetch_failure"]["exit"].as_u64()
        );
        Ok(())
    }
}
