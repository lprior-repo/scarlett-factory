use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let program = args
        .next()
        .unwrap_or_else(|| OsString::from("install-native-user-service"));
    let rest: Vec<OsString> = args.collect();
    deploy_native::installer::run_cli(&program, &rest)
}
