use std::error::Error;
use std::fs;

use super::JobRequest;
use super::compiler_image::{CompilerImageStore, snapshot_workspace};

#[tokio::test]
async fn candidates_keep_workspace_edits_and_build_outputs_private() -> Result<(), Box<dyn Error>> {
    let source = tempfile::tempdir()?;
    let roots = tempfile::tempdir()?;
    let cache = tempfile::tempdir()?;
    fs::write(source.path().join("Cargo.toml"), "[package]\nname='tiny'\n")?;
    fs::write(source.path().join("input"), b"original")?;
    let first = roots.path().join("first");
    let second = roots.path().join("second");
    let first_key = snapshot_workspace(source.path(), &first, 4096)?
        .ok_or("first workspace fingerprint missing")?;
    let second_key = snapshot_workspace(source.path(), &second, 4096)?
        .ok_or("second workspace fingerprint missing")?;
    let store = CompilerImageStore::new(cache.path())?;
    let request = JobRequest::CargoCheck {
        package: "tiny".into(),
    };
    let first_target = roots.path().join("first-target");
    let second_target = roots.path().join("second-target");
    let first_session = store
        .prepare_target(
            &first,
            &first,
            Some(&first_key),
            None,
            "toolchain",
            &request,
            &first_target,
        )
        .await?;
    let second_session = store
        .prepare_target(
            &second,
            &second,
            Some(&second_key),
            None,
            "toolchain",
            &request,
            &second_target,
        )
        .await?;
    assert!(first_session.is_some());
    fs::write(first.join("input"), b"first edit")?;
    fs::write(second.join("input"), b"second edit")?;
    fs::write(first_target.join("artifact"), b"first output")?;
    fs::write(second_target.join("artifact"), b"second output")?;
    assert_eq!(fs::read(source.path().join("input"))?, b"original");
    assert_eq!(fs::read(first.join("input"))?, b"first edit");
    assert_eq!(fs::read(second.join("input"))?, b"second edit");
    assert_eq!(fs::read(first_target.join("artifact"))?, b"first output");
    assert_eq!(fs::read(second_target.join("artifact"))?, b"second output");
    drop(first_session);
    drop(second_session);
    Ok(())
}
