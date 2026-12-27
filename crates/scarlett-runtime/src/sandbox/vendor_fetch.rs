//! Adds locked crates.io packages that the vendor directory lacks.
//!
//! Builds run without network, so a change that adds a dependency could not be
//! compiled. The checkout is untrusted: Cargo would read its configuration, so
//! the packages are downloaded here, and only from crates.io. Each archive must
//! match the checksum in the lockfile.

use std::collections::HashSet;
use std::error::Error;
use std::fs;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use rustix::fs::{FlockOperation, flock};
use sha2::{Digest, Sha256};

use super::FetchCancellation;
use super::vendor::{LockedPackage, locked_packages};

const DOWNLOADS: &str = "https://static.crates.io/crates";
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const MAX_LOCK: u64 = 8 * 1024 * 1024;
const MAX_PACKAGES: usize = 2_000;
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;
/// What one fetch may unpack in total. Every file counts as at least a block.
const MAX_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;
const MAX_VENDOR: u64 = 16 * 1024 * 1024 * 1024;
const BLOCK: u64 = 4096;
const VENDOR_LOCK: &str = ".scarlett-vendor.lock";
const PARALLEL: usize = 8;
const TIME_LIMIT: Duration = Duration::from_secs(120);

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// The bytes a fetch may still unpack. Unpacking runs on threads that outlive a
/// cancelled fetch, so dropping the fetch empties the budget to stop them.
struct Budget(Arc<AtomicU64>);

impl Drop for Budget {
    fn drop(&mut self) {
        self.0.store(u64::MAX, Ordering::Release);
    }
}

fn spend(budget: &AtomicU64, bytes: u64) -> Result<()> {
    budget
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
            if left == u64::MAX {
                None
            } else {
                left.checked_sub(bytes)
            }
        })
        .map(|_| ())
        .map_err(|_| "the fetch was stopped or unpacked too much".into())
}

#[derive(Debug, PartialEq, Eq)]
struct Missing {
    name: String,
    directory: String,
    checksum: String,
}

/// Downloads what `project/Cargo.lock` needs and the vendor directory lacks.
/// Failures are only logged: staging then names the missing package.
pub(crate) async fn fetch_missing(project: &Path, cancel: FetchCancellation) {
    let Some(vendor) = std::env::var_os("SCARLETT_CARGO_VENDOR").filter(|value| !value.is_empty())
    else {
        return;
    };
    let lock = project.join("Cargo.lock");
    let vendor = PathBuf::from(vendor);
    fetch_until(cancel, async {
        let lock = tokio::task::spawn_blocking(move || {
            if !fs::symlink_metadata(&lock)
                .is_ok_and(|file| file.is_file() && file.len() <= MAX_LOCK)
            {
                return None;
            }
            fs::read_to_string(lock).ok()
        })
        .await;
        if let Ok(Some(lock)) = lock {
            fetch(lock, &vendor, DOWNLOADS).await;
        }
    })
    .await;
}

async fn fetch_until(mut cancel: FetchCancellation, fetch: impl Future<Output = ()>) {
    tokio::select! {
        biased;
        _ = cancel.wait() => {}
        result = tokio::time::timeout(TIME_LIMIT, fetch) => {
            if result.is_err() {
                tracing::warn!("downloading missing crates took too long");
            }
        }
    }
}

async fn lock_vendor(vendor: &Path) -> Result<fs::File> {
    let vendor = vendor.to_path_buf();
    let lock = tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&vendor)?;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(vendor.join(VENDOR_LOCK))
    })
    .await??;
    loop {
        match flock(lock.as_fd(), FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(lock),
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

async fn plan_fetch(lock: String, vendor: &Path) -> Result<(Arc<fs::File>, Vec<Missing>, u64)> {
    let guard = lock_vendor(vendor).await?;
    let vendor = vendor.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let missing = missing(&lock, &vendor);
        let used = if missing.is_empty() {
            0
        } else {
            vendor_usage(&vendor)?
        };
        Ok((Arc::new(guard), missing, used))
    })
    .await?
}

async fn fetch(lock: String, vendor: &Path, downloads: &str) {
    let (guard, missing, used) = match plan_fetch(lock, vendor).await {
        Ok(plan) => plan,
        Err(error) => {
            tracing::warn!(%error, "missing crates cannot be downloaded");
            return;
        }
    };
    if missing.is_empty() {
        return;
    }
    let remaining = MAX_VENDOR.saturating_sub(used);
    if remaining == 0 {
        tracing::warn!("shared crate vendor directory is full");
        return;
    }
    let client = match reqwest::Client::builder()
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .user_agent("scarlett-factory")
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "missing crates cannot be downloaded");
            return;
        }
    };
    let budget = Budget(Arc::new(AtomicU64::new(remaining.min(MAX_UNPACKED))));
    futures_util::stream::iter(missing)
        .for_each_concurrent(PARALLEL, |package| {
            let client = &client;
            let budget = Arc::clone(&budget.0);
            let guard = Arc::clone(&guard);
            async move {
                let directory = package.directory.clone();
                match add(client, downloads, vendor, package, budget, guard).await {
                    Ok(()) => tracing::info!(package = %directory, "added a crate for offline builds"),
                    Err(error) => {
                        tracing::warn!(package = %directory, %error, "a missing crate could not be added");
                    }
                }
            }
        })
        .await;
}

fn vendor_usage(root: &Path) -> Result<u64> {
    fn usage(directory: &Path, root: bool) -> Result<u64> {
        fs::read_dir(directory)?.try_fold(0_u64, |used, entry| {
            let entry = entry?;
            if root && entry.file_name() == VENDOR_LOCK {
                return Ok(used);
            }
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            let bytes = if metadata.is_dir() {
                usage(&path, false)?
            } else {
                charge(metadata.len())
            };
            Ok(used.saturating_add(bytes))
        })
    }
    usage(root, true)
}

fn charge(bytes: u64) -> u64 {
    bytes.max(BLOCK).saturating_add(BLOCK - 1) / BLOCK * BLOCK
}

fn missing(lock: &str, vendor: &Path) -> Vec<Missing> {
    let mut seen = HashSet::new();
    locked_packages(lock)
        .filter(|package| package.source == CRATES_IO)
        .filter_map(|package| {
            let LockedPackage { name, checksum, .. } = package;
            let directory = package.directory();
            let checksum = checksum?.to_owned();
            (!vendor.join(&directory).is_dir() && seen.insert(directory.clone())).then(|| Missing {
                name: name.to_owned(),
                directory,
                checksum,
            })
        })
        .take(MAX_PACKAGES)
        .collect()
}

async fn add(
    client: &reqwest::Client,
    downloads: &str,
    vendor: &Path,
    package: Missing,
    budget: Arc<AtomicU64>,
    guard: Arc<fs::File>,
) -> Result<()> {
    let file = package.directory.replace('+', "%2B");
    let url = format!("{downloads}/{}/{file}.crate", package.name);
    let response = client.get(url).send().await?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!("the download answered {}", response.status()).into());
    }
    let mut archive = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        if archive.len() + chunk.len() > MAX_ARCHIVE {
            return Err("the archive is too large".into());
        }
        archive.extend_from_slice(&chunk);
    }
    let vendor = vendor.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        install(&archive, &vendor, &package, &budget)
    })
    .await?
}

/// Unpacks beside the final place and renames, so a reader never sees half a
/// package. Cargo ignores directories whose name starts with a dot.
fn install(archive: &[u8], vendor: &Path, package: &Missing, budget: &AtomicU64) -> Result<()> {
    if format!("{:x}", Sha256::digest(archive)) != package.checksum {
        return Err("the archive does not match the lockfile's checksum".into());
    }
    let staging = tempfile::Builder::new()
        .prefix(".fetch-")
        .tempdir_in(vendor)?;
    let root = staging.path().join(&package.directory);
    fs::create_dir(&root)?;
    unpack(archive, &root, &package.directory, budget)?;
    if !root.join("Cargo.toml").is_file() {
        return Err("the archive has no manifest".into());
    }
    spend(budget, BLOCK)?;
    fs::write(
        root.join(".cargo-checksum.json"),
        serde_json::to_vec(&serde_json::json!({"files": {}, "package": package.checksum}))?,
    )?;
    let target = vendor.join(&package.directory);
    spend(budget, 0)?;
    match fs::rename(&root, &target) {
        // Another job added the same package first.
        Err(_) if target.is_dir() => Ok(()),
        result => Ok(result?),
    }
}

fn unpack(archive: &[u8], root: &Path, directory: &str, budget: &AtomicU64) -> Result<()> {
    let unpacked = flate2::read::GzDecoder::new(archive).take(MAX_UNPACKED);
    let mut archive = tar::Archive::new(unpacked);
    for entry in archive.entries()? {
        let mut entry = entry?;
        spend(budget, charge(entry.size()))?;
        let kind = entry.header().entry_type();
        if kind.is_dir() || kind.is_pax_global_extensions() {
            continue;
        }
        if !kind.is_file() {
            return Err("the archive holds something other than files".into());
        }
        let path = entry.path()?.into_owned();
        let inside = path.strip_prefix(directory)?;
        if inside.as_os_str().is_empty()
            || !inside
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err("the archive names a path outside its package".into());
        }
        let target = root.join(inside);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let executable = entry.header().mode()? & 0o111 != 0;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if executable { 0o755 } else { 0o644 })
            .open(target)?;
        let mut left = entry.size();
        while left != 0 {
            spend(budget, 0)?;
            let chunk = left.min(256 * 1024);
            if io::copy(&mut entry.by_ref().take(chunk), &mut file)? != chunk {
                return Err("the archive is cut short or too large".into());
            }
            left -= chunk;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "vendor_fetch_tests.rs"]
mod tests;
