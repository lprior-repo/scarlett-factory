use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use super::{CompilerImageStore, copy_on_write, make_removable, tree_digest};

struct RemovableTempDir(tempfile::TempDir);

impl RemovableTempDir {
    fn new() -> std::io::Result<Self> {
        tempfile::tempdir().map(Self)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for RemovableTempDir {
    fn drop(&mut self) {
        make_removable(self.0.path());
    }
}

#[tokio::test]
async fn target_cache_only_reuses_verified_successful_builds() -> Result<(), Box<dyn Error>> {
    let worktree = tempfile::tempdir()?;
    let cache = tempfile::tempdir()?;
    let private = tempfile::tempdir()?;
    fs::write(
        worktree.path().join("Cargo.toml"),
        "[package]\nname='tiny'\n",
    )?;
    fs::write(worktree.path().join("Cargo.lock"), "version = 4\n")?;
    let key = tree_digest(worktree.path()).ok_or("missing workspace fingerprint")?;
    let store = CompilerImageStore::new(cache.path())?;
    let request = crate::sandbox::JobRequest::CargoCheck {
        package: String::from("tiny"),
    };
    let failed_target = private.path().join("failed");
    let failed = store
        .prepare_target(
            worktree.path(),
            worktree.path(),
            Some(&key),
            None,
            "toolchain",
            &request,
            &failed_target,
        )
        .await?
        .ok_or("target caching unexpectedly disabled")?;
    fs::write(failed_target.join("untrusted"), b"failed build output")?;
    failed.publish(false);

    let verified_target = private.path().join("verified");
    let verified = store
        .prepare_target(
            worktree.path(),
            worktree.path(),
            Some(&key),
            None,
            "toolchain",
            &request,
            &verified_target,
        )
        .await?
        .ok_or("target caching unexpectedly disabled")?;
    assert!(!verified_target.join("untrusted").exists());
    fs::write(verified_target.join("verified"), b"successful build output")?;
    verified.publish(true);

    let reused_target = private.path().join("reused");
    let reused = store
        .prepare_target(
            worktree.path(),
            worktree.path(),
            Some(&key),
            None,
            "toolchain",
            &request,
            &reused_target,
        )
        .await?
        .ok_or("target cache was not available")?;
    assert_eq!(
        fs::read(reused_target.join("verified"))?,
        b"successful build output"
    );
    // A failed or cancelled replacement must be disposable: mutating the
    // private target cannot corrupt the previously verified cache entry.
    fs::write(reused_target.join("verified"), b"failed replacement")?;
    fs::write(reused_target.join("untrusted"), b"cancelled output")?;
    reused.publish(false);

    let preserved_target = private.path().join("preserved");
    let preserved = store
        .prepare_target(
            worktree.path(),
            worktree.path(),
            Some(&key),
            None,
            "toolchain",
            &request,
            &preserved_target,
        )
        .await?
        .ok_or("target cache was not preserved after failed replacement")?;
    assert_eq!(
        fs::read(preserved_target.join("verified"))?,
        b"successful build output"
    );
    assert!(!preserved_target.join("untrusted").exists());
    let cached = preserved.cached.clone();
    preserved.publish(false);

    fs::write(cached.join("target/verified"), b"corrupted build output")?;
    let clean = private.path().join("clean");
    let replacement = store
        .prepare_target(
            worktree.path(),
            worktree.path(),
            Some(&key),
            None,
            "toolchain",
            &request,
            &clean,
        )
        .await?
        .ok_or("cache recovery disabled")?;
    assert!(!clean.join("verified").exists());
    assert!(!cached.exists());
    let entry = cached.file_name().ok_or("missing target key")?;
    assert!(
        fs::read_dir(cache.path().join("targets"))?
            .flatten()
            .any(
                |e| e.file_name().as_encoded_bytes().starts_with(b"quarantine-")
                    && e.path().join(entry).join("target/verified").is_file()
            )
    );
    replacement.publish(false);

    fs::write(
        worktree.path().join("Cargo.toml"),
        "[package]\nname='changed'\n",
    )?;
    let changed_target = private.path().join("changed");
    assert!(
        store
            .prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                &changed_target,
            )
            .await?
            .is_none()
    );
    Ok(())
}

#[test]
fn cloned_target_is_private_from_its_cache_source() -> Result<(), Box<dyn Error>> {
    let source = tempfile::tempdir()?;
    let clone_parent = tempfile::tempdir()?;
    let cached = source.path().join("target");
    let private = clone_parent.path().join("target");
    fs::create_dir(&cached)?;
    fs::write(cached.join("artifact"), b"verified bytes")?;
    copy_on_write(&cached, &private)?;
    fs::write(private.join("artifact"), b"untrusted rewrite")?;
    assert_eq!(fs::read(cached.join("artifact"))?, b"verified bytes");
    Ok(())
}

#[test]
fn fingerprint_tracks_file_contents_and_names() -> Result<(), Box<dyn Error>> {
    let tree = tempfile::tempdir()?;
    fs::write(tree.path().join("one.rs"), b"first")?;
    let first = tree_digest(tree.path()).ok_or("missing fingerprint")?;
    fs::write(tree.path().join("one.rs"), b"other")?;
    let changed = tree_digest(tree.path()).ok_or("missing changed fingerprint")?;
    assert_ne!(first, changed);
    fs::remove_file(tree.path().join("one.rs"))?;
    fs::write(tree.path().join("two.rs"), b"first")?;
    let renamed = tree_digest(tree.path()).ok_or("missing renamed fingerprint")?;
    assert_ne!(first, renamed);
    Ok(())
}

#[test]
fn compiler_image_uses_current_toolchain_contents_for_identity() -> Result<(), Box<dyn Error>> {
    use crate::sandbox::Toolchain;
    use std::os::unix::fs::PermissionsExt;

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
    let (first, first_key) = store.prepare_toolchain(&toolchain, |destination| {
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
    })?;
    assert!(first.join("bin/rustc").is_file());
    let driver = source.path().join("lib/librustc_driver-test.so");
    let initial_length = fs::metadata(&driver)?.len();
    // Filesystem timestamps are coarse enough for a same-size rewrite to keep
    // the old stamp, which would pass for an unchanged toolchain.
    let modified = fs::metadata(&driver)?.modified()?;
    fs::write(&driver, b"change")?;
    fs::File::options()
        .write(true)
        .open(&driver)?
        .set_modified(modified + std::time::Duration::from_secs(1))?;
    assert_eq!(fs::metadata(&driver)?.len(), initial_length);
    fs::set_permissions(&first.join("bin/rustc"), fs::Permissions::from_mode(0o755))?;
    let (_, second_key) = store.prepare_toolchain(&toolchain, |destination| {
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
    })?;
    assert_ne!(first_key, second_key);
    Ok(())
}

#[test]
fn pinned_image_with_changed_bytes_is_quarantined_and_restaged() -> Result<(), Box<dyn Error>> {
    use crate::sandbox::Toolchain;
    use std::os::unix::fs::PermissionsExt;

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
    let toolchain = Toolchain {
        cargo: bindir.join("cargo"),
        rustc: bindir.join("rustc"),
    };
    let store = super::CompilerImageStore::new(cache.path())?;
    let stage = |contents: &'static [u8]| {
        move |destination: &Path| -> Result<(), crate::sandbox::SandboxError> {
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
                fs::write(&executable, contents).map_err(|error| {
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
            fs::write(destination.join("lib/rustlib/marker"), contents).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            Ok(())
        }
    };

    let (image, key) = store.prepare_toolchain(&toolchain, stage(b"original"))?;
    assert_eq!(fs::read(image.join("bin/rustc"))?, b"original");

    // Mutable replacement after the pin: swap the pinned bytes without
    // updating the receipt.
    let pinned = image;
    fs::set_permissions(pinned.join("bin/rustc"), fs::Permissions::from_mode(0o644))?;
    fs::write(pinned.join("bin/rustc"), b"replaced")?;

    // A reader must never observe the mismatched bytes, and the corrupt
    // entry must be quarantined as evidence before a clean image lands.
    assert!(
        store
            .prepare_toolchain(&toolchain, |_| panic!("corrupt hit restaged"))
            .is_err()
    );
    assert!(!pinned.exists());
    let (fresh, fresh_key) = store.prepare_toolchain(&toolchain, stage(b"original"))?;
    assert_eq!(fresh_key, key);
    assert_eq!(fs::read(fresh.join("bin/rustc"))?, b"original");
    let mut quarantined = None;
    for evidence in fs::read_dir(cache.path().join("images"))?.flatten() {
        if !evidence
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"quarantine-")
        {
            continue;
        }
        let candidate = evidence.path().join(&key).join("toolchain/bin/rustc");
        if candidate.is_file() {
            quarantined = Some(fs::read(candidate)?);
        }
    }
    assert_eq!(
        quarantined
            .as_deref()
            .ok_or("corrupt image was not quarantined")?,
        b"replaced"
    );
    assert!(
        cache
            .path()
            .join("images")
            .join(format!("{key}.lock"))
            .is_file()
    );

    // The rebuilt image keeps serving unchanged bytes on later pins.
    let (again, again_key) = store.prepare_toolchain(&toolchain, |_| {
        Err(crate::sandbox::SandboxError::Staging {
            message: "restaged image unexpectedly missed".into(),
        })
    })?;
    assert_eq!(again_key, key);
    assert_eq!(fs::read(again.join("bin/rustc"))?, b"original");

    // The active job must keep using this verified directory after its
    // cache pathname is replaced by a different tree.
    use std::os::fd::AsRawFd;
    let pinned = store.prepare_toolchain_pinned(&toolchain, |_| {
        Err(crate::sandbox::SandboxError::Staging {
            message: "restaged image unexpectedly missed".into(),
        })
    })?;
    let image = again.parent().ok_or("toolchain image path has no parent")?;
    let displaced = cache.path().join("images/displaced-image");
    fs::rename(image, &displaced)?;
    let replacement = image.join("toolchain/bin");
    fs::create_dir_all(&replacement)?;
    fs::write(replacement.join("rustc"), b"replacement compiler")?;
    let active_job_fd = pinned.try_clone_file()?;
    let pinned_path = PathBuf::from(format!("/proc/self/fd/{}/.", active_job_fd.as_raw_fd()));
    assert_eq!(fs::read(pinned_path.join("bin/rustc"))?, b"original");
    assert_eq!(
        fs::read(image.join("toolchain/bin/rustc"))?,
        b"replacement compiler"
    );
    Ok(())
}

#[test]
fn corrupt_configured_compiler_image_is_rejected_before_execution() -> Result<(), Box<dyn Error>>
{
    use crate::sandbox::Toolchain;
    use std::os::unix::fs::PermissionsExt;

    let source = tempfile::tempdir()?;
    let cache = RemovableTempDir::new()?;
    let bindir = source.path().join("bin");
    fs::create_dir_all(&bindir)?;
    fs::create_dir_all(source.path().join("lib/rustlib"))?;
    for name in ["cargo", "rustc", "rustdoc"] {
        let executable = bindir.join(name);
        fs::write(&executable, b"source tool")?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    }
    let toolchain = Toolchain {
        cargo: bindir.join("cargo"),
        rustc: bindir.join("rustc"),
    };
    let store = super::CompilerImageStore::new(cache.path())?;
    let (image_toolchain, image_key) = store.prepare_toolchain(&toolchain, |destination| {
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
            fs::write(&executable, b"verified tool").map_err(|error| {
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
        fs::write(destination.join("lib/rustlib/marker"), b"verified").map_err(|error| {
            crate::sandbox::SandboxError::Staging {
                message: error.to_string(),
            }
        })?;
        Ok(())
    })?;
    let image = image_toolchain.parent().ok_or("image path has no parent")?;
    fs::set_permissions(
        image_toolchain.join("bin/rustc"),
        fs::Permissions::from_mode(0o644),
    )?;
    fs::write(image_toolchain.join("bin/rustc"), b"corrupt tool")?;

    let starts = std::sync::atomic::AtomicUsize::new(0);
    let rejected = store.prepare_toolchain_pinned(&toolchain, |_| {
        starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    });
    assert!(matches!(
        rejected,
        Err(crate::sandbox::SandboxError::Staging { .. })
    ));
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(!image.exists());
    assert!(
        cache
            .path()
            .join("images")
            .join(format!("{image_key}.lock"))
            .is_file()
    );
    Ok(())
}

include!("compiler_image_failure_tests.rs");
