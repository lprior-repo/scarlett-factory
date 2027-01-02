#[test]
fn rejected_staging_is_deleted_although_its_tree_is_read_only() -> Result<(), Box<dyn Error>> {
    use crate::sandbox::{SandboxError, Toolchain};
    use std::os::unix::fs::PermissionsExt;

    fn staging(error: std::io::Error) -> SandboxError {
        SandboxError::Staging {
            message: error.to_string(),
        }
    }

    let source = tempfile::tempdir()?;
    let cache = RemovableTempDir::new()?;
    let bindir = source.path().join("bin");
    fs::create_dir_all(&bindir)?;
    fs::create_dir_all(source.path().join("lib/rustlib"))?;
    for name in ["cargo", "rustc", "rustdoc"] {
        let executable = bindir.join(name);
        fs::write(&executable, b"fake tool")?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    }
    let toolchain = Toolchain {
        cargo: bindir.join("cargo"),
        rustc: bindir.join("rustc"),
    };
    let store = CompilerImageStore::new(cache.path())?;

    // The staged tree is made read-only before it is judged incomplete
    // (no rustdoc), so deleting it needs write access restored first.
    let rejected = store.prepare_toolchain(&toolchain, |destination| {
        fs::create_dir_all(destination.join("bin")).map_err(staging)?;
        fs::create_dir_all(destination.join("lib/rustlib/nested")).map_err(staging)?;
        for name in ["cargo", "rustc"] {
            let executable = destination.join("bin").join(name);
            fs::write(&executable, b"staged").map_err(staging)?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
                .map_err(staging)?;
        }
        fs::write(destination.join("lib/rustlib/nested/marker"), b"staged").map_err(staging)?;
        Ok(())
    });
    assert_eq!(
        rejected.err(),
        Some(SandboxError::Staging {
            message: "staged Rust toolchain is incomplete".into(),
        })
    );
    let leaked = fs::read_dir(cache.path().join("images"))?
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| name.as_encoded_bytes().starts_with(b"compiler-image-"))
        .collect::<Vec<_>>();
    assert!(leaked.is_empty(), "rejected staging leaked {leaked:?}");
    Ok(())
}

#[test]
fn pin_failure_is_corrupt_only_with_evidence_of_damage() {
    use super::{PinError, pin_failure};
    use rustix::io::Errno;

    let path = Path::new("/cache/images/key");
    for errno in [
        Errno::NOENT,
        Errno::NOTDIR,
        Errno::LOOP,
        Errno::ACCESS,
        Errno::PERM,
        Errno::ISDIR,
    ] {
        let failure = pin_failure(path, errno.into());
        assert!(
            matches!(failure, PinError::Corrupt(_)),
            "{errno:?}: {failure:?}"
        );
    }
    for errno in [
        Errno::MFILE,
        Errno::NFILE,
        Errno::NOMEM,
        Errno::IO,
        Errno::INTR,
    ] {
        let failure = pin_failure(path, errno.into());
        assert!(
            matches!(failure, PinError::Unverified(_)),
            "{errno:?}: {failure:?}"
        );
    }
    // The tree walker's own structural rejections carry no errno.
    let walker = std::io::Error::other("unsupported file type in compiler input");
    assert!(matches!(pin_failure(path, walker), PinError::Corrupt(_)));
}

#[test]
fn only_corrupt_pin_failures_quarantine_and_the_cause_survives() -> Result<(), Box<dyn Error>> {
    use super::{PinError, reject_pin_failure};
    use crate::sandbox::SandboxError;

    let images = tempfile::tempdir()?;
    let image = images.path().join("key");
    fs::create_dir(&image)?;
    fs::write(image.join("marker"), b"good bytes")?;
    let cause = || SandboxError::Staging {
        message: "descriptor limit reached".into(),
    };
    let quarantined = || {
        fs::read_dir(images.path()).map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b"quarantine-")
                })
                .count()
        })
    };

    // A check that could not finish leaves the image where it is.
    assert_eq!(
        reject_pin_failure(images.path(), &image, PinError::Unverified(cause())),
        cause()
    );
    assert_eq!(fs::read(image.join("marker"))?, b"good bytes");
    assert_eq!(quarantined()?, 0);

    // Provable damage moves it aside as evidence and reports the cause.
    assert_eq!(
        reject_pin_failure(images.path(), &image, PinError::Corrupt(cause())),
        cause()
    );
    assert!(!image.exists());
    assert_eq!(quarantined()?, 1);

    // A quarantine that cannot run must not replace the cause.
    let SandboxError::Staging { message } =
        reject_pin_failure(images.path(), &image, PinError::Corrupt(cause()))
    else {
        return Err("quarantine failure changed the error kind".into());
    };
    assert!(message.contains("descriptor limit reached"), "{message}");
    Ok(())
}

#[test]
fn unopenable_image_store_is_unverified_and_a_missing_receipt_is_corrupt()
-> Result<(), Box<dyn Error>> {
    use super::{PinError, pin_verified_toolchain};

    let root = tempfile::tempdir()?;
    let images = root.path().join("images");
    let key = "0".repeat(64);
    let image = images.join(&key);

    // Nothing is known about an image whose store cannot be opened.
    let failure = pin_verified_toolchain(&images, &image, &key);
    assert!(
        matches!(failure, Err(PinError::Unverified(_))),
        "{failure:?}"
    );

    // An image that lost its receipt is damaged.
    fs::create_dir_all(image.join("toolchain"))?;
    let failure = pin_verified_toolchain(&images, &image, &key);
    assert!(matches!(failure, Err(PinError::Corrupt(_))), "{failure:?}");
    Ok(())
}

#[test]
fn workspace_snapshot_isolated_and_omits_generated_tree() -> Result<(), Box<dyn Error>> {
    let source = tempfile::tempdir()?;
    let snapshot_parent = tempfile::tempdir()?;
    fs::create_dir(source.path().join("src"))?;
    fs::write(source.path().join("src/lib.rs"), b"source")?;
    fs::create_dir(source.path().join("target"))?;
    fs::write(source.path().join("target/stale"), b"must not copy")?;
    let snapshot = snapshot_parent.path().join("workspace");
    let source_digest = super::snapshot_workspace(source.path(), &snapshot, 1024)?;
    assert_eq!(source_digest, super::tree_digest(&snapshot));
    assert!(!snapshot.join("target").exists());
    fs::write(snapshot.join("src/lib.rs"), b"sandbox mutation")?;
    assert_eq!(fs::read(source.path().join("src/lib.rs"))?, b"source");
    Ok(())
}

#[test]
fn workspace_snapshot_hash_failures_fail_closed_and_clean_incomplete_copy()
-> Result<(), Box<dyn Error>> {
    use std::cell::Cell;

    let source = tempfile::tempdir()?;
    fs::write(source.path().join("input"), b"source")?;

    let before_failure = tempfile::tempdir()?;
    let before_destination = before_failure.path().join("workspace");
    let result =
        super::snapshot_workspace_with_digest(source.path(), &before_destination, 1024, |_| {
            None
        });
    assert!(result.is_err());
    assert!(!before_destination.exists());

    let after_copy_failure = tempfile::tempdir()?;
    let after_copy_destination = after_copy_failure.path().join("workspace");
    let calls = Cell::new(0);
    let result = super::snapshot_workspace_with_digest(
        source.path(),
        &after_copy_destination,
        1024,
        |path| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                None
            } else {
                super::tree_digest(path)
            }
        },
    );
    assert!(result.is_err());
    assert!(!after_copy_destination.exists());

    let after_source_failure = tempfile::tempdir()?;
    let after_source_destination = after_source_failure.path().join("workspace");
    let calls = Cell::new(0);
    let result = super::snapshot_workspace_with_digest(
        source.path(),
        &after_source_destination,
        1024,
        |path| {
            calls.set(calls.get() + 1);
            if calls.get() == 3 {
                None
            } else {
                super::tree_digest(path)
            }
        },
    );
    assert!(result.is_err());
    assert!(!after_source_destination.exists());

    let existing_parent = tempfile::tempdir()?;
    let existing_destination = existing_parent.path().join("workspace");
    fs::create_dir(&existing_destination)?;
    fs::write(existing_destination.join("owned"), b"keep")?;
    let result = super::snapshot_workspace_with_digest(
        source.path(),
        &existing_destination,
        1024,
        super::tree_digest,
    );
    assert!(result.is_err());
    assert_eq!(fs::read(existing_destination.join("owned"))?, b"keep");
    Ok(())
}

#[test]
fn workspace_snapshot_rejects_source_changes_during_copy() -> Result<(), Box<dyn Error>> {
    use std::cell::Cell;

    let source = tempfile::tempdir()?;
    fs::write(source.path().join("input"), b"source")?;
    let parent = tempfile::tempdir()?;
    let destination = parent.path().join("workspace");
    let calls = Cell::new(0);
    let result =
        super::snapshot_workspace_with_digest(source.path(), &destination, 1024, |path| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                let digest = super::tree_digest(path);
                fs::write(source.path().join("input"), b"changed").ok()?;
                digest
            } else {
                super::tree_digest(path)
            }
        });
    assert!(result.is_err());
    assert!(!destination.exists());
    assert_eq!(fs::read(source.path().join("input"))?, b"changed");
    Ok(())
}

#[test]
fn workspace_snapshot_rejects_a_mismatched_destination_digest() -> Result<(), Box<dyn Error>> {
    use std::cell::Cell;

    let source = tempfile::tempdir()?;
    fs::write(source.path().join("input"), b"source")?;
    let parent = tempfile::tempdir()?;
    let destination = parent.path().join("workspace");
    let calls = Cell::new(0);
    let result =
        super::snapshot_workspace_with_digest(source.path(), &destination, 1024, |path| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                Some("different digest".into())
            } else {
                super::tree_digest(path)
            }
        });
    assert!(result.is_err());
    assert!(!destination.exists());
    Ok(())
}

#[test]
fn workspace_snapshot_hash_failure_cleans_read_only_copy_without_changing_source()
-> Result<(), Box<dyn Error>> {
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;

    let source = RemovableTempDir::new()?;
    let source_file = source.path().join("input");
    fs::write(&source_file, b"source")?;
    fs::set_permissions(source.path(), fs::Permissions::from_mode(0o555))?;
    let parent = tempfile::tempdir()?;
    let destination = parent.path().join("workspace");
    let calls = Cell::new(0);
    let result =
        super::snapshot_workspace_with_digest(source.path(), &destination, 1024, |path| {
            calls.set(calls.get() + 1);
            if calls.get() == 3 {
                None
            } else {
                super::tree_digest(path)
            }
        });
    assert!(result.is_err());
    assert!(!destination.exists());
    assert_eq!(fs::read(source_file)?, b"source");
    fs::set_permissions(source.path(), fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[test]
fn snapshot_preserves_nested_target_source_directory() -> Result<(), Box<dyn Error>> {
    let source = tempfile::tempdir()?;
    let snapshot_parent = tempfile::tempdir()?;
    fs::create_dir_all(source.path().join("crates/demo/target"))?;
    fs::write(
        source.path().join("crates/demo/target/config.rs"),
        b"source",
    )?;
    let snapshot = snapshot_parent.path().join("workspace");
    super::snapshot_workspace(source.path(), &snapshot, 1024)?;
    assert_eq!(
        fs::read(snapshot.join("crates/demo/target/config.rs"))?,
        b"source"
    );
    Ok(())
}

#[test]
fn compiler_image_rechecks_under_persistent_lock() -> Result<(), Box<dyn Error>> {
    use crate::sandbox::Toolchain;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let source = tempfile::tempdir()?;
    let cache = RemovableTempDir::new()?;
    let bindir = source.path().join("bin");
    let rustlib = source.path().join("lib/rustlib");
    fs::create_dir_all(&bindir)?;
    fs::create_dir_all(&rustlib)?;
    for name in ["cargo", "rustc", "rustdoc"] {
        let executable = bindir.join(name);
        fs::write(&executable, b"fake tool")?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    }
    fs::write(source.path().join("lib/librustc_driver-test.so"), b"driver")?;
    let toolchain = Toolchain {
        cargo: bindir.join("cargo"),
        rustc: bindir.join("rustc"),
    };
    let store = super::CompilerImageStore::new(cache.path())?;
    let staging_calls = AtomicUsize::new(0);
    let callback = |destination: &Path| -> Result<(), crate::sandbox::SandboxError> {
        staging_calls.fetch_add(1, Ordering::SeqCst);
        fs::create_dir_all(destination.join("bin")).map_err(|error| {
            crate::sandbox::SandboxError::Staging {
                message: error.to_string(),
            }
        })?;
        fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
            crate::sandbox::SandboxError::Staging {
                message: error.to_string(),
            }
        })?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = destination.join("bin").join(name);
            fs::write(&executable, b"cached").map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                |error| crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                },
            )?;
        }
        fs::write(destination.join("lib/rustlib/marker"), b"cached").map_err(|error| {
            crate::sandbox::SandboxError::Staging {
                message: error.to_string(),
            }
        })?;
        Ok(())
    };
    let (_, first_key) = store.prepare_toolchain(&toolchain, callback)?;
    let (second, second_key) = store.prepare_toolchain(&toolchain, |_| {
        Err(crate::sandbox::SandboxError::Staging {
            message: "cache unexpectedly missed".into(),
        })
    })?;
    assert_eq!(first_key, second_key);
    assert!(second.join("bin/cargo").is_file());
    fs::set_permissions(second.join("bin/rustc"), fs::Permissions::from_mode(0o755))?;
    fs::write(second.join("bin/rustc"), b"tamper")?;
    assert!(
        store
            .prepare_toolchain(&toolchain, |_| {
                Err(crate::sandbox::SandboxError::Staging {
                    message: "corrupt image was unexpectedly reused".into(),
                })
            })
            .is_err()
    );
    assert_eq!(staging_calls.load(Ordering::SeqCst), 1);
    assert!(
        cache
            .path()
            .join("images")
            .join(format!("{first_key}.lock"))
            .is_file()
    );
    Ok(())
}

#[tokio::test]
async fn target_cache_slot_is_held_until_release_and_recovers() -> Result<(), Box<dyn Error>> {
    let worktree = tempfile::tempdir()?;
    let cache = tempfile::tempdir()?;
    fs::write(
        worktree.path().join("Cargo.toml"),
        "[package]\nname='tiny'\n",
    )?;
    let key = tree_digest(worktree.path()).ok_or("missing workspace fingerprint")?;
    let store = CompilerImageStore::new(cache.path())?;
    let request = crate::sandbox::JobRequest::CargoTest {
        package: String::from("tiny"),
        filter: None,
    };
    let private = cache.path().join("private-slot");
    let prepare = |path| {
        store.prepare_target(
            worktree.path(),
            worktree.path(),
            Some(&key),
            None,
            "toolchain",
            &request,
            path,
        )
    };
    let subscriber = cache.path().join("subscriber");
    let recovered_dir = cache.path().join("recovered");
    let first = prepare(&private).await?.ok_or("missing producer")?;
    {
        let cancelled = prepare(&subscriber);
        tokio::pin!(cancelled);
        tokio::select! {
            biased;
            _ = &mut cancelled => panic!("second producer admitted"),
            _ = std::future::ready(()) => {}
        }
    }
    assert!(!subscriber.exists());
    drop(first);
    let replacement = prepare(&recovered_dir)
        .await?
        .ok_or("no replacement producer")?;
    fs::write(recovered_dir.join("artifact"), b"recovered")?;
    let waiting = prepare(&subscriber);
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("partial output visible"),
        _ = std::future::ready(()) => {}
    }
    replacement.publish(true);
    let hit = waiting
        .await?
        .ok_or("subscriber did not reuse published bytes")?;
    assert_eq!(fs::read(subscriber.join("artifact"))?, b"recovered");
    assert!(!hit.publish);
    assert!(hit.lock.is_none());
    Ok(())
}
