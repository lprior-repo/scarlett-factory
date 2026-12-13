use std::path::Path;

use mastra_embed::local::{Error, LocalBge};

#[test]
fn non_library_file_returns_ort_init_error() -> Result<(), Box<dyn std::error::Error>> {
    let not_a_library = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let Err(Error::OrtInit(message)) =
        LocalBge::load(Path::new("/nonexistent/model"), &not_a_library)
    else {
        return Err("load of a non-library file must return OrtInit".into());
    };
    assert!(message.contains("Cargo.toml"), "{message}");
    Ok(())
}
