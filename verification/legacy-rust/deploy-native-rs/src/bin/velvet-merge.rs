use std::ffi::OsString;
use std::process::ExitCode;

use deploy_native::dispatch::{VelvetTarget, exec_velvet};

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    exec_velvet(VelvetTarget::Merge, &args)
}
