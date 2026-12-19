use std::ffi::OsStr;

pub fn run_once(command: &str, args: &[impl AsRef<OsStr>]) -> Option<bool> {
    match args {
        [cmd] if cmd.as_ref() == command => Some(false),
        [cmd, flag] if cmd.as_ref() == command && flag.as_ref() == "--once" => Some(true),
        _ => None,
    }
}

pub fn once_exit_code(success: bool) -> u8 {
    u8::from(!success)
}

#[test]
fn malformed_flags_never_start_a_worker() {
    assert_eq!(run_once("feed", &["feed"]), Some(false));
    assert_eq!(run_once("merge", &["merge", "--once"]), Some(true));
    assert_eq!(run_once("feed", &["feed", "--onec"]), None);
    assert_eq!(run_once("merge", &["merge", "--once", "extra"]), None);
}

#[derive(Debug, thiserror::Error)]
#[error("TypeError: fetch failed")]
pub struct FetchFailure;

pub fn pass_failure(error: &anyhow::Error) -> String {
    if error.is::<FetchFailure>() {
        format!("pass failed: {error:#}")
    } else {
        format!("pass failed: Error: {error:#}")
    }
}

#[test]
fn worker_errors_match_recordings() -> Result<(), Box<dyn std::error::Error>> {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("parity/velvet-error-recordings.json"))?;
    let worker = env!("CARGO_PKG_NAME").trim_start_matches("velvet-");
    assert_eq!(cases["usage"][worker], crate::USAGE);
    assert_eq!(cases["usage"]["exit"], 2);

    let http = &cases[format!("{worker}_http_503")];
    let expected = http["message"].as_str().ok_or("missing HTTP error")?;
    assert_eq!(
        pass_failure(&anyhow::anyhow!("{expected}")),
        format!("pass failed: Error: {expected}")
    );
    assert_eq!(http["exit"], once_exit_code(false));

    let fetch = &cases[format!("{worker}_fetch_failure")];
    assert_eq!(fetch["message"], pass_failure(&FetchFailure.into()));
    assert_eq!(fetch["exit"], once_exit_code(false));
    Ok(())
}
