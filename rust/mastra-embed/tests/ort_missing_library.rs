//! A missing ONNX Runtime library is reported as `OrtInit` naming the path, not a panic.
//! Own test binary: the ONNX Runtime load is cached per process.

use std::path::Path;

use mastra_embed::local::{Error, LocalBge};

#[test]
fn missing_library_returns_ort_init_error_with_path() -> Result<(), Box<dyn std::error::Error>> {
    let missing = Path::new("/nonexistent/scarlett/libonnxruntime.so.1");
    let Err(Error::OrtInit(message)) = LocalBge::load(Path::new("/nonexistent/model"), missing)
    else {
        return Err("load without a library must return OrtInit".into());
    };
    assert!(
        message.contains("/nonexistent/scarlett/libonnxruntime.so.1"),
        "{message}"
    );
    Ok(())
}
