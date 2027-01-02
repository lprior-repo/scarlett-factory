use std::io::Write;
use std::process::Command;

use super::{MAX_METADATA_BYTES, metadata_output};

#[test]
fn metadata_writer() {
    if std::env::var_os("SCARLETT_METADATA_WRITER").is_none() {
        return;
    }
    let mut output = std::io::stdout().lock();
    let block = [b'x'; 8192];
    for _ in 0..(MAX_METADATA_BYTES / block.len() as u64 + 128) {
        if output.write_all(&block).is_err() {
            return;
        }
    }
}

#[test]
fn oversized_metadata_is_rejected_without_waiting_for_a_blocked_writer() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "quality::tests::metadata_writer", "--nocapture"]);
    command.env("SCARLETT_METADATA_WRITER", "1");
    assert!(metadata_output(&mut command).is_err());
}
