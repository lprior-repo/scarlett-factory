use std::ffi::OsString;
use std::io;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use super::Frame;
use super::engine;
use super::{
    CaptureError, CaptureLimits, STATUS_GIT_ERROR, STATUS_GONE, STATUS_NOT_REPOSITORY,
    capture_frame, git_failure, head_frame, io_failure,
};

pub fn main() -> ExitCode {
    let frame = match run() {
        Ok(frame) => frame,
        Err(error) => error_frame(&error),
    };
    match write_frame(&frame) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "scarlett-safe-git: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<Frame, CaptureError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(io_failure)?;
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let operation = arguments
        .first()
        .and_then(|argument| argument.to_str())
        .ok_or_else(|| git_failure("helper operation is missing"))?;
    match operation {
        "head" if arguments.len() == 1 => {
            let head = runtime.block_on(engine::head(Path::new("/workspace")))?;
            Ok(head_frame(head))
        }
        "capture" if arguments.len() == 5 => {
            let limits = parse_limits(&arguments)?;
            let base = arguments
                .get(1)
                .and_then(|argument| argument.to_str())
                .ok_or_else(|| git_failure("capture base is not valid text"))?;
            let capture =
                runtime.block_on(engine::capture(Path::new("/workspace"), base, &limits))?;
            Ok(capture_frame(capture))
        }
        _ => Err(git_failure("helper arguments are invalid")),
    }
}

fn parse_limits(arguments: &[OsString]) -> Result<CaptureLimits, CaptureError> {
    let patch_bytes = parse_number(arguments.get(2), "patch byte")?;
    let file_bytes = parse_number(arguments.get(3), "file byte")?;
    let files = parse_number(arguments.get(4), "file count")?;
    Ok(CaptureLimits {
        patch_bytes,
        file_bytes,
        files,
    })
}

fn parse_number<T>(argument: Option<&OsString>, label: &str) -> Result<T, CaptureError>
where
    T: std::str::FromStr,
{
    let value = argument
        .and_then(|argument| argument.to_str())
        .ok_or_else(|| git_failure(format!("helper {label} limit is missing")))?;
    value
        .parse::<T>()
        .map_err(|_| git_failure(format!("helper {label} limit is invalid")))
}

fn error_frame(error: &CaptureError) -> Frame {
    let status = match error {
        CaptureError::Gone => STATUS_GONE,
        CaptureError::NotRepository => STATUS_NOT_REPOSITORY,
        CaptureError::Git(_) => STATUS_GIT_ERROR,
    };
    let payload = match error {
        CaptureError::Git(message) => message.as_bytes().to_vec(),
        CaptureError::Gone | CaptureError::NotRepository => Vec::new(),
    };
    Frame {
        status,
        flags: 0,
        head: None,
        payload,
    }
}

fn write_frame(frame: &Frame) -> Result<(), CaptureError> {
    let encoded = frame.encode()?;
    let mut stdout = io::stdout().lock();
    stdout.write_all(&encoded).map_err(io_failure)?;
    stdout.flush().map_err(io_failure)
}
