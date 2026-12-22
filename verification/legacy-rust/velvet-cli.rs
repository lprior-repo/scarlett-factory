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


