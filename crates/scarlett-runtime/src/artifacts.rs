//! Bounded, content-addressed immutable artifact storage.
//!
//! The object bytes and their checked rkyv index are published with an atomic
//! no-clobber hard link. Readers only accept a valid index and independently
//! re-hash the object bytes before returning them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests {
    use super::{ArtifactStore, MAX_ARTIFACT_BYTES};
    use std::fs;
    use std::io;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn stores_and_verifies_content_addressed_bytes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ArtifactStore::open(directory.path())?;
        let empty = store.put(b"")?;
        let payload = store.put(b"proof evidence")?;

        assert_eq!(empty.len(), 64);
        assert!(
            empty
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert_eq!(store.get(&empty)?, b"");
        assert_eq!(store.get(&payload)?, b"proof evidence");
        Ok(())
    }

    #[test]
    fn concurrent_writers_publish_one_immutable_value() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(ArtifactStore::open(directory.path())?);
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                thread::spawn(move || store.put(b"shared artifact"))
            })
            .collect();

        let digests: Vec<_> = workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .map_err(|_| io::Error::other("artifact writer panicked"))?
            })
            .collect::<io::Result<_>>()?;
        assert!(digests.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(store.get(&digests[0])?, b"shared artifact");
        Ok(())
    }

    #[test]
    fn rejects_invalid_digests_corrupt_indexes_and_corrupt_objects() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ArtifactStore::open(directory.path())?;
        assert_eq!(
            store.get("../escape").err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );

        let digest = store.put(b"verified bytes")?;
        fs::write(store.object_path(&digest), b"altered bytes")?;
        assert_eq!(
            store.get(&digest).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );

        let corrupt = store.put(b"another artifact")?;
        fs::write(store.index_path(&corrupt), b"not an rkyv archive")?;
        assert_eq!(
            store.get(&corrupt).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        Ok(())
    }

    #[test]
    fn rejects_valid_indexes_swapped_between_artifacts() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ArtifactStore::open(directory.path())?;
        let first = store.put(b"first artifact")?;
        let second = store.put(b"second artifact")?;
        let unaffected = store.put(b"unaffected artifact")?;

        let first_index = store.index_path(&first);
        let second_index = store.index_path(&second);
        let first_bytes = fs::read(&first_index)?;
        let second_bytes = fs::read(&second_index)?;
        fs::write(&first_index, &second_bytes)?;
        fs::write(&second_index, &first_bytes)?;

        assert_eq!(
            store.get(&first).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert_eq!(
            store.get(&second).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert_eq!(store.get(&unaffected)?, b"unaffected artifact");
        Ok(())
    }
    #[test]
    fn rejects_oversized_inputs_before_publishing() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ArtifactStore::open(directory.path())?;
        let oversized = vec![0; MAX_ARTIFACT_BYTES + 1];
        assert_eq!(
            store.put(&oversized).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        Ok(())
    }
}

use rkyv::{Archive, Deserialize, Serialize};

mod verification;
pub use verification::{CachedEvidence, VerificationCache, VerificationInputs};

/// Largest accepted artifact. The limit is enforced before any disk writes and
/// again while reading, including if a file grows after its metadata is read.
pub const MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;
const MAX_INDEX_BYTES: usize = 4096;
const INDEX_VERSION: u8 = 1;

#[derive(Archive, Deserialize, Serialize)]
struct ArtifactIndex {
    version: u8,
    digest: String,
    length: u64,
}

/// A content-addressed artifact store rooted at a directory on one filesystem.
///
/// Writes are immutable and safe to race: a staged file is linked into place
/// without replacing an existing object. `put` checks a racing writer's value,
/// and `get` checks both the bounded rkyv index and the object's BLAKE3 digest.
pub struct ArtifactStore {
    root: PathBuf,
}

impl ArtifactStore {
    /// Opens (creating as needed) a store under `root`.
    pub fn open(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root.join("objects"))?;
        fs::create_dir_all(root.join("indexes"))?;
        Ok(Self {
            root: fs::canonicalize(root)?,
        })
    }

    /// Stores bytes immutably and returns their lowercase BLAKE3 digest.
    pub fn put(&self, bytes: &[u8]) -> io::Result<String> {
        if bytes.len() > MAX_ARTIFACT_BYTES {
            return Err(invalid_input("artifact exceeds the configured size limit"));
        }

        let digest = blake3::hash(bytes).to_hex().to_string();
        let object_path = self.object_path(&digest);
        let index_path = self.index_path(&digest);
        create_parent(&object_path)?;
        create_parent(&index_path)?;

        if !publish_immutable(&object_path, bytes)? {
            let existing = read_bounded(&object_path, MAX_ARTIFACT_BYTES)?;
            if existing.len() != bytes.len() || existing.as_slice() != bytes {
                return Err(invalid_data("existing artifact does not match its digest"));
            }
        }

        let index = ArtifactIndex {
            version: INDEX_VERSION,
            digest: digest.clone(),
            length: u64::try_from(bytes.len())
                .map_err(|_| invalid_input("artifact length is not representable"))?,
        };
        let encoded = encode_index(&index)?;
        if !publish_immutable(&index_path, &encoded)? {
            let existing = read_artifact_index(&index_path)?;
            validate_artifact_index(&existing, &digest)?;
            if existing.length != index.length {
                return Err(invalid_data(
                    "existing artifact index has a conflicting length",
                ));
            }
        }

        Ok(digest)
    }

    /// Loads an artifact only when its checked index and content digest agree.
    pub fn get(&self, digest: &str) -> io::Result<Vec<u8>> {
        validate_digest(digest)?;
        let index = read_artifact_index(&self.index_path(digest))?;
        validate_artifact_index(&index, digest)?;

        let bytes = read_bounded(&self.object_path(digest), MAX_ARTIFACT_BYTES)?;
        if u64::try_from(bytes.len()).ok() != Some(index.length)
            || blake3::hash(&bytes).to_hex().as_str() != digest
        {
            return Err(invalid_data(
                "artifact content failed integrity verification",
            ));
        }
        Ok(bytes)
    }

    fn object_path(&self, digest: &str) -> PathBuf {
        self.root.join("objects").join(&digest[..2]).join(digest)
    }

    fn index_path(&self, digest: &str) -> PathBuf {
        self.root
            .join("indexes")
            .join(&digest[..2])
            .join(format!("{digest}.rkyv"))
    }
}

fn validate_digest(digest: &str) -> io::Result<()> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid_input(
            "digest must be 64 lowercase hexadecimal characters",
        ));
    }
    Ok(())
}

fn validate_artifact_index(index: &ArtifactIndex, digest: &str) -> io::Result<()> {
    if index.version != INDEX_VERSION || index.digest != digest {
        return Err(invalid_data("artifact index does not match its path"));
    }
    let maximum = u64::try_from(MAX_ARTIFACT_BYTES)
        .map_err(|_| invalid_data("artifact size limit is not representable"))?;
    if index.length > maximum {
        return Err(invalid_data(
            "artifact index exceeds the configured size limit",
        ));
    }
    Ok(())
}

fn encode_index(index: &ArtifactIndex) -> io::Result<Vec<u8>> {
    let encoded = rkyv::to_bytes::<rkyv::rancor::Error>(index)
        .map_err(|_| io::Error::other("could not encode artifact index"))?;
    if encoded.len() > MAX_INDEX_BYTES {
        return Err(invalid_data(
            "encoded artifact index exceeds its size limit",
        ));
    }
    Ok(encoded.to_vec())
}

fn read_artifact_index(path: &Path) -> io::Result<ArtifactIndex> {
    let bytes = read_bounded(path, MAX_INDEX_BYTES)?;
    rkyv::from_bytes::<ArtifactIndex, rkyv::rancor::Error>(&bytes)
        .map_err(|_| invalid_data("artifact index failed rkyv validation"))
}

/// Stages in the destination directory and uses an atomic, no-replace hard
/// link as the publication point. `false` means another writer already won.
fn publish_immutable(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_input("immutable file path has no parent directory"))?;
    fs::create_dir_all(parent)?;

    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;

    match fs::hard_link(staged.path(), path) {
        Ok(()) => {
            File::open(parent)?.sync_all()?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

fn create_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_input("artifact path has no parent directory"))?;
    fs::create_dir_all(parent)
}

fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(invalid_data("store entry is not a regular file"));
    }
    let maximum =
        u64::try_from(limit).map_err(|_| invalid_input("read limit is not representable"))?;
    if metadata.len() > maximum {
        return Err(invalid_data(
            "store entry exceeds its configured size limit",
        ));
    }

    let file = OpenOptions::new().read(true).open(path)?;
    let capacity = usize::try_from(metadata.len())
        .map_err(|_| invalid_data("store entry length is not representable"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve(capacity)
        .map_err(|_| io::Error::other("could not reserve bounded read buffer"))?;
    let read_limit = u64::try_from(limit)
        .ok()
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| invalid_input("read limit is not representable"))?;
    file.take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid_data(
            "store entry grew beyond its configured size limit",
        ));
    }
    Ok(bytes)
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
