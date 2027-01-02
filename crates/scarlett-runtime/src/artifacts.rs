//! Bounded, content-addressed immutable artifact storage.
//!
//! The object bytes and their checked rkyv index are published with an atomic
//! no-clobber hard link. Readers only accept a valid index and independently
//! re-hash the object bytes before returning them. Read and ingest boundaries
//! revalidate on every access: a failed verification quarantines the
//! offending entry under `quarantine/` as preserved evidence (first corruption
//! wins, never overwritten) and clears the live slot, so mutated bytes are
//! never served and the content address can be re-ingested with verified bytes.

#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(test)]
mod tests {
    use super::access::{ArtifactAccessScope, AuthorizedAccess};
    use super::{ArtifactStore, MAX_ARTIFACT_BYTES, read_bounded};
    use ring::signature::KeyPair;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Barrier};
    #[test]
    fn bounded_reader_preserves_content_missing_and_size_limit() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("artifact");
        fs::write(&file, b"proof")?;

        assert_eq!(read_bounded(&file, 5)?, b"proof");
        assert_eq!(
            read_bounded(&file, 4).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        fs::write(&file, b"")?;
        assert_eq!(read_bounded(&file, 0)?, b"");
        assert_eq!(
            read_bounded(&directory.path().join("missing"), 5)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::NotFound)
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn bounded_reader_rejects_symlinks_and_nonregular_files() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let regular = directory.path().join("regular");
        fs::write(&regular, b"contents")?;
        let link = directory.path().join("link");
        std::os::unix::fs::symlink(&regular, &link)?;
        assert_eq!(
            read_bounded(&link, 64).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert_eq!(
            read_bounded(directory.path(), 64)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );

        let fifo = directory.path().join("pipe");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::Mode::from_bits_retain(0o600),
        )?;
        assert_eq!(
            read_bounded(&fifo, 64).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn artifact_object_and_index_shard_symlinks_cannot_escape_store() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let payload = b"confined artifact bytes";
        let digest = blake3::hash(payload).to_hex().to_string();
        let shard = &digest[..2];

        let object_shard = directory.path().join("objects").join(shard);
        std::os::unix::fs::symlink(outside.path(), &object_shard)?;
        assert_eq!(
            store
                .put_scoped(&access, payload)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert!(!outside.path().join(&digest).exists());
        fs::remove_file(&object_shard)?;

        let index_shard = directory.path().join("indexes").join(shard);
        fs::remove_dir(&index_shard)?;
        std::os::unix::fs::symlink(outside.path(), &index_shard)?;
        assert_eq!(
            store
                .put_scoped(&access, payload)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert!(!outside.path().join(format!("{digest}.rkyv")).exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn artifact_reads_do_not_follow_symlinked_shard_directories() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let payload = b"read must stay in store";
        let digest = store.put_scoped(&access, payload)?;
        let shard = &digest[..2];

        let object_shard = directory.path().join("objects").join(shard);
        let saved_object_shard = directory.path().join("objects").join("saved-shard");
        fs::rename(&object_shard, &saved_object_shard)?;
        fs::write(outside.path().join(&digest), payload)?;
        std::os::unix::fs::symlink(outside.path(), &object_shard)?;
        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert_eq!(fs::read(outside.path().join(&digest))?, payload);
        Ok(())
    }

    use std::thread;

    fn test_access(store: &ArtifactStore) -> io::Result<AuthorizedAccess> {
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let scope = ArtifactAccessScope::new("artifact-test", "repository")?;
        let signature = private.sign(&super::access::signed_scope_payload(&scope));
        let binding = super::access::encode_signed_binding(&scope, signature.as_ref())?;
        store.authorize_signed_binding(&binding)
    }

    fn test_store(directory: &Path) -> io::Result<ArtifactStore> {
        let authority = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        ArtifactStore::initialize_with_trusted_caller_authority(
            directory,
            authority.public_key().as_ref(),
        )
    }

    #[test]
    fn stores_and_verifies_content_addressed_bytes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let empty = store.put_scoped(&access, b"")?;
        let payload = store.put_scoped(&access, b"proof evidence")?;

        assert_eq!(empty.len(), 64);
        assert!(
            empty
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert_eq!(store.get_scoped(&empty, &access)?, b"");
        assert_eq!(store.get_scoped(&payload, &access)?, b"proof evidence");
        Ok(())
    }

    #[test]
    fn concurrent_writers_publish_one_immutable_value() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(test_store(directory.path())?);
        let access = test_access(&store)?;
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                let access = access.clone();
                thread::spawn(move || store.put_scoped(&access, b"shared artifact"))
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
        assert_eq!(store.get_scoped(&digests[0], &access)?, b"shared artifact");
        Ok(())
    }

    #[test]
    fn rejects_invalid_digests_corrupt_indexes_and_corrupt_objects() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        assert_eq!(
            store
                .get_scoped("../escape", &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );

        let digest = store.put_scoped(&access, b"verified bytes")?;
        fs::write(store.object_path(&digest), b"altered bytes")?;
        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );

        let corrupt = store.put_scoped(&access, b"another artifact")?;
        fs::write(store.index_path(&corrupt), b"not an rkyv archive")?;
        assert_eq!(
            store
                .get_scoped(&corrupt, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        Ok(())
    }

    #[test]
    fn rejects_valid_indexes_swapped_between_artifacts() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let first = store.put_scoped(&access, b"first artifact")?;
        let second = store.put_scoped(&access, b"second artifact")?;
        let unaffected = store.put_scoped(&access, b"unaffected artifact")?;

        let first_index = store.index_path(&first);
        let second_index = store.index_path(&second);
        let first_bytes = fs::read(&first_index)?;
        let second_bytes = fs::read(&second_index)?;
        fs::write(&first_index, &second_bytes)?;
        fs::write(&second_index, &first_bytes)?;

        assert_eq!(
            store
                .get_scoped(&first, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert_eq!(
            store
                .get_scoped(&second, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert_eq!(
            store.get_scoped(&unaffected, &access)?,
            b"unaffected artifact"
        );
        Ok(())
    }
    #[test]
    fn rejects_oversized_inputs_before_publishing() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let oversized = vec![0; MAX_ARTIFACT_BYTES + 1];
        assert_eq!(
            store
                .put_scoped(&access, &oversized)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        Ok(())
    }

    fn quarantined_object_path(directory: &Path, digest: &str) -> PathBuf {
        directory
            .join("quarantine")
            .join("objects")
            .join(&digest[..2])
            .join(digest)
    }

    fn quarantined_index_path(directory: &Path, digest: &str) -> PathBuf {
        directory
            .join("quarantine")
            .join("indexes")
            .join(&digest[..2])
            .join(format!("{digest}.rkyv"))
    }

    #[test]
    fn pinned_read_keeps_its_snapshot_and_quarantines_a_changed_object() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let digest = store.put_scoped(&access, b"pinned image")?;
        let pin = store.pin_scoped(&digest, &access)?;
        assert_eq!(pin.digest(), digest);
        assert_eq!(pin.bytes(), b"pinned image");

        fs::remove_file(store.object_path(&digest))?;
        fs::write(store.object_path(&digest), b"replacement bytes")?;
        assert_eq!(pin.bytes(), b"pinned image");
        assert_eq!(
            pin.finish().err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert!(!store.object_path(&digest).exists());
        assert_eq!(
            fs::read(quarantined_object_path(directory.path(), &digest))?,
            b"replacement bytes"
        );
        Ok(())
    }

    #[test]
    fn quarantines_corrupt_objects_and_preserves_evidence() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let digest = store.put_scoped(&access, b"original evidence")?;
        let object_path = store.object_path(&digest);
        fs::write(&object_path, b"mutated evidence")?;

        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert!(!object_path.exists());
        assert_eq!(
            fs::read(quarantined_object_path(directory.path(), &digest))?,
            b"mutated evidence"
        );
        // Object corruption leaves the index untouched.
        assert!(store.index_path(&digest).exists());
        Ok(())
    }

    #[test]
    fn reingest_repairs_digest_after_quarantine() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let digest = store.put_scoped(&access, b"repairable evidence")?;
        fs::write(store.object_path(&digest), b"mutated evidence")?;
        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );

        // Re-ingest repairs the slot under the same content address.
        assert_eq!(store.put_scoped(&access, b"repairable evidence")?, digest);
        assert_eq!(store.get_scoped(&digest, &access)?, b"repairable evidence");

        // Quarantine evidence survives the repair untouched.
        assert_eq!(
            fs::read(quarantined_object_path(directory.path(), &digest))?,
            b"mutated evidence"
        );
        Ok(())
    }

    #[test]
    fn cold_ingest_does_not_accept_a_corrupt_existing_object() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let payload = b"cold-ingest evidence";
        let digest = store.put_scoped(&access, payload)?;
        fs::write(store.object_path(&digest), b"unverified mutation")?;

        // A fresh store handle must validate the disk slot instead of trusting
        // that the content-addressed path already exists.
        let reopened = test_store(directory.path())?;
        assert_eq!(reopened.put_scoped(&access, payload)?, digest);
        assert_eq!(reopened.get_scoped(&digest, &access)?, payload);
        assert_eq!(
            fs::read(quarantined_object_path(directory.path(), &digest))?,
            b"unverified mutation"
        );
        Ok(())
    }

    #[test]
    fn concurrent_readers_never_receive_mutated_bytes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(test_store(directory.path())?);
        let access = test_access(&store)?;
        let digest = store.put_scoped(&access, b"concurrent evidence")?;
        fs::write(store.object_path(&digest), b"mutated evidence")?;

        let barrier = Arc::new(Barrier::new(9));
        let readers: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                let access = access.clone();
                let barrier = Arc::clone(&barrier);
                let digest = digest.clone();
                thread::spawn(move || {
                    barrier.wait();
                    store.get_scoped(&digest, &access)
                })
            })
            .collect();
        barrier.wait();

        for reader in readers {
            match reader
                .join()
                .map_err(|_| io::Error::other("artifact reader panicked"))?
            {
                // A reader that caught the mutation sees integrity failure;
                // one arriving after quarantine sees the emptied slot.
                Ok(bytes) => assert_eq!(bytes, b"concurrent evidence"),
                Err(error) => assert!(
                    matches!(
                        error.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                    ),
                    "unexpected reader error: {error:?}"
                ),
            }
        }
        assert_eq!(
            fs::read(quarantined_object_path(directory.path(), &digest))?,
            b"mutated evidence"
        );
        Ok(())
    }

    #[test]
    fn concurrent_repair_readers_reingest_verified_bytes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(test_store(directory.path())?);
        let access = test_access(&store)?;
        let payload = b"repair under concurrency".to_vec();
        let digest = store.put_scoped(&access, &payload)?;
        fs::write(store.object_path(&digest), b"mutated evidence")?;

        let barrier = Arc::new(Barrier::new(7));
        let repair = {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            let payload = payload.clone();
            let access = access.clone();
            thread::spawn(move || {
                barrier.wait();
                store.put_scoped(&access, &payload)
            })
        };
        let readers: Vec<_> = (0..5)
            .map(|_| {
                let store = Arc::clone(&store);
                let access = access.clone();
                let barrier = Arc::clone(&barrier);
                let digest = digest.clone();
                thread::spawn(move || {
                    barrier.wait();
                    store.get_scoped(&digest, &access)
                })
            })
            .collect();
        barrier.wait();

        let repaired = repair
            .join()
            .map_err(|_| io::Error::other("artifact repair panicked"))?
            .map_err(|error| io::Error::other(format!("artifact repair failed: {error}")))?;
        assert_eq!(repaired, digest);
        for reader in readers {
            match reader
                .join()
                .map_err(|_| io::Error::other("artifact reader panicked"))?
            {
                Ok(bytes) => assert_eq!(bytes, payload),
                Err(error) => assert!(
                    matches!(
                        error.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                    ),
                    "unexpected reader error: {error:?}"
                ),
            }
        }
        // Once the racing repair lands, the verified bytes are servable.
        assert_eq!(store.get_scoped(&digest, &access)?, payload);
        assert_eq!(
            fs::read(quarantined_object_path(directory.path(), &digest))?,
            b"mutated evidence"
        );
        Ok(())
    }

    #[test]
    fn pinned_read_quarantines_a_replaced_index_and_keeps_snapshot_bytes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let digest = store.put_scoped(&access, b"stable image")?;
        let pin = store.pin_scoped(&digest, &access)?;
        let index_path = store.index_path(&digest);
        fs::remove_file(&index_path)?;
        fs::write(&index_path, b"replacement index")?;

        assert_eq!(pin.bytes(), b"stable image");
        assert_eq!(
            pin.finish().err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert!(!index_path.exists());
        assert_eq!(
            fs::read(quarantined_index_path(directory.path(), &digest))?,
            b"replacement index"
        );
        assert!(store.object_path(&digest).exists());
        Ok(())
    }

    #[test]
    fn quarantines_corrupt_indexes_and_reingests_index() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store)?;
        let digest = store.put_scoped(&access, b"indexed evidence")?;
        let index_path = store.index_path(&digest);
        fs::write(&index_path, b"corrupted index bytes")?;

        assert_eq!(
            store
                .get_scoped(&digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData)
        );
        assert!(!index_path.exists());
        assert_eq!(
            fs::read(quarantined_index_path(directory.path(), &digest))?,
            b"corrupted index bytes"
        );
        // The object survives index quarantine; re-ingest restores the index.
        assert!(store.object_path(&digest).exists());
        assert_eq!(store.put_scoped(&access, b"indexed evidence")?, digest);
        assert_eq!(store.get_scoped(&digest, &access)?, b"indexed evidence");
        assert!(index_path.exists());
        Ok(())
    }
}

use rkyv::{Archive, Deserialize, Serialize};

mod verification;
pub use verification::{CachedEvidence, VerificationCache, VerificationInputs};
pub mod access;
pub mod action_key;
pub mod flight;
pub mod rejection;
pub mod s3;
pub mod tree;

/// Largest accepted artifact. The limit is enforced before any disk writes and
/// again while reading, including if a file grows after its metadata is read.
pub const MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;
const MAX_INDEX_BYTES: usize = 4096;
const INDEX_VERSION: u8 = 1;
const QUARANTINE_DIR: &str = "quarantine";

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
    remote: Option<Arc<s3::S3Artifacts>>,
    #[cfg(unix)]
    root_dir: Arc<File>,
}

fn remote_from_env() -> io::Result<Option<Arc<s3::S3Artifacts>>> {
    Ok(s3::S3Artifacts::from_environment()
        .map_err(io::Error::other)?
        .map(Arc::new))
}

impl ArtifactStore {
    /// Opens (creating as needed) a store under `root`.
    pub fn open(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let root = fs::canonicalize(root)?;
        #[cfg(unix)]
        let root_dir = {
            use rustix::fs::{Mode, OFlags, open};
            let descriptor = open(
                &root,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            Arc::new(File::from(descriptor))
        };
        #[cfg(unix)]
        for name in ["objects", "indexes", QUARANTINE_DIR, "access"] {
            let _ = open_directory_at(&root_dir, name, true)?;
        }
        #[cfg(not(unix))]
        {
            for name in ["objects", "indexes", QUARANTINE_DIR, "access"] {
                fs::create_dir_all(root.join(name))?;
            }
        }
        Ok(Self {
            root,
            remote: remote_from_env()?,
            #[cfg(unix)]
            root_dir,
        })
    }

    #[cfg(test)]
    pub(crate) fn open_with_remote(root: &Path, remote: s3::S3Artifacts) -> io::Result<Self> {
        Self::open(root).map(|store| store.with_remote(Arc::new(remote)))
    }

    pub fn with_remote(mut self, remote: Arc<s3::S3Artifacts>) -> Self {
        self.remote = Some(remote);
        self
    }

    /// Stores bytes immutably and returns their lowercase BLAKE3 digest.
    fn put(&self, bytes: &[u8]) -> io::Result<String> {
        if bytes.len() > MAX_ARTIFACT_BYTES {
            return Err(invalid_input("artifact exceeds the configured size limit"));
        }

        let digest = blake3::hash(bytes).to_hex().to_string();
        let _writer = self.lock_shard(&digest, true)?;
        #[cfg(unix)]
        let (object_dir, index_dir) = (
            self.open_shard_dir("objects", &digest[..2], true)?,
            self.open_shard_dir("indexes", &digest[..2], true)?,
        );
        #[cfg(not(unix))]
        let (object_path, index_path) = (self.object_path(&digest), self.index_path(&digest));
        #[cfg(not(unix))]
        {
            create_parent(&object_path)?;
            create_parent(&index_path)?;
        }

        #[cfg(unix)]
        let object_published = publish_immutable_at(&object_dir, &digest, bytes)?;
        #[cfg(not(unix))]
        let object_published = publish_immutable(&object_path, bytes)?;
        if !object_published {
            self.reconcile_object(&digest, bytes)?;
        }

        let index = ArtifactIndex {
            version: INDEX_VERSION,
            digest: digest.clone(),
            length: u64::try_from(bytes.len())
                .map_err(|_| invalid_input("artifact length is not representable"))?,
        };
        let encoded = encode_index(&index)?;
        #[cfg(unix)]
        let index_published =
            publish_immutable_at(&index_dir, &format!("{digest}.rkyv"), &encoded)?;
        #[cfg(not(unix))]
        let index_published = publish_immutable(&index_path, &encoded)?;
        if !index_published {
            self.reconcile_index(&digest, &encoded, index.length)?;
        }

        Ok(digest)
    }

    /// Loads an artifact only when its checked index and content digest agree.
    ///
    /// A failed verification quarantines the offending entry (index or object)
    /// under `quarantine/` as preserved evidence and clears the live slot, so
    /// mutated bytes are never served again and the content address can be
    /// re-ingested. Missing entries propagate as `NotFound` without quarantine.
    #[cfg(test)]
    fn get(&self, digest: &str) -> io::Result<Vec<u8>> {
        self.pin(digest)?.finish()
    }

    fn pin(&self, digest: &str) -> io::Result<ArtifactPin> {
        self.pin_with_lock(digest, false, false)
    }

    fn pin_with_lock(
        &self,
        digest: &str,
        exclusive: bool,
        nonblocking: bool,
    ) -> io::Result<ArtifactPin> {
        validate_digest(digest)?;
        let reader = if nonblocking {
            self.try_lock_shard(digest, exclusive)?
        } else {
            self.lock_shard(digest, exclusive)?
        };
        #[cfg(unix)]
        let index = match read_artifact_index_at(
            &self.open_shard_dir("indexes", &digest[..2], false)?,
            &format!("{digest}.rkyv"),
        ) {
            Ok(index) => index,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
            Err(error) if error.kind() != io::ErrorKind::InvalidData => return Err(error),
            Err(error) => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
        };
        #[cfg(not(unix))]
        let index = match read_artifact_index(&self.index_path(digest)) {
            Ok(index) => index,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
            Err(error) if error.kind() != io::ErrorKind::InvalidData => {
                return Err(error);
            }
            Err(error) => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
        };
        if let Err(error) = validate_artifact_index(&index, digest) {
            self.quarantine_after_failed_pin(digest, reader, exclusive)?;
            return Err(error);
        }

        #[cfg(unix)]
        let bytes = match read_bounded_at(
            &self.open_shard_dir("objects", &digest[..2], false)?,
            digest,
            MAX_ARTIFACT_BYTES,
        ) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
            Err(error) if error.kind() != io::ErrorKind::InvalidData => return Err(error),
            Err(error) => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
        };
        #[cfg(not(unix))]
        let bytes = match read_bounded(&self.object_path(digest), MAX_ARTIFACT_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
            Err(error) if error.kind() != io::ErrorKind::InvalidData => return Err(error),
            Err(error) => {
                self.quarantine_after_failed_pin(digest, reader, exclusive)?;
                return Err(error);
            }
        };
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            self.quarantine_after_failed_pin(digest, reader, exclusive)?;
            return Err(invalid_data(
                "artifact content failed integrity verification",
            ));
        }
        if u64::try_from(bytes.len()).ok() != Some(index.length) {
            self.quarantine_after_failed_pin(digest, reader, exclusive)?;
            return Err(invalid_data("artifact index length mismatch"));
        }
        Ok(ArtifactPin {
            root: self.root.clone(),
            #[cfg(unix)]
            root_dir: Arc::clone(&self.root_dir),
            digest: digest.to_owned(),
            bytes,
            reader: Some(reader),
            exclusive,
            completed: false,
        })
    }

    // Keep a stale reader from unlinking a replacement after quarantine.
    // Shard directories are stable across processes and never replaced by repair.
    fn lock_shard(&self, digest: &str, write: bool) -> io::Result<fs::File> {
        #[cfg(unix)]
        let shard = self.open_shard_dir("indexes", &digest[..2], write)?;
        #[cfg(unix)]
        let _shard = {
            if write {
                shard.lock()?
            } else {
                shard.lock_shared()?;
            }
            return Ok(shard);
        };
        #[cfg(not(unix))]
        {
            let path = self.root.join("indexes").join(&digest[..2]);
            if write {
                fs::create_dir_all(&path)?;
            }
            let shard = fs::File::open(path)?;
            if write {
                shard.lock()?;
            } else {
                shard.lock_shared()?;
            }
            Ok(shard)
        }
    }
    fn try_lock_shard(&self, digest: &str, write: bool) -> io::Result<fs::File> {
        #[cfg(unix)]
        let shard = self.open_shard_dir("indexes", &digest[..2], write)?;
        #[cfg(unix)]
        {
            if write {
                shard.try_lock().map_err(|error| match error {
                    std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
                    std::fs::TryLockError::Error(error) => error,
                })?;
            } else {
                shard.try_lock_shared().map_err(|error| match error {
                    std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
                    std::fs::TryLockError::Error(error) => error,
                })?;
            }
            return Ok(shard);
        }
        #[cfg(not(unix))]
        {
            let path = self.root.join("indexes").join(&digest[..2]);
            if write {
                fs::create_dir_all(&path)?;
            }
            let shard = fs::File::open(path)?;
            if write {
                shard.try_lock().map_err(|error| match error {
                    std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
                    std::fs::TryLockError::Error(error) => error,
                })?;
            } else {
                shard.try_lock_shared().map_err(|error| match error {
                    std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
                    std::fs::TryLockError::Error(error) => error,
                })?;
            }
            Ok(shard)
        }
    }

    #[cfg(unix)]
    fn open_shard_dir(&self, area: &str, shard: &str, create: bool) -> io::Result<File> {
        let area = open_directory_at(&self.root_dir, area, false)?;
        open_directory_at(&area, shard, create)
    }

    #[cfg(unix)]
    fn open_shard_dir_under(
        &self,
        parent_name: &str,
        area: &str,
        shard: &str,
        create: bool,
    ) -> io::Result<File> {
        let parent = open_directory_at(&self.root_dir, parent_name, false)?;
        let area = open_directory_at(&parent, area, create)?;
        open_directory_at(&area, shard, create)
    }

    #[cfg(any(test, not(unix)))]
    fn object_path(&self, digest: &str) -> PathBuf {
        self.root.join("objects").join(&digest[..2]).join(digest)
    }

    #[cfg(any(test, not(unix)))]
    fn index_path(&self, digest: &str) -> PathBuf {
        self.root
            .join("indexes")
            .join(&digest[..2])
            .join(format!("{digest}.rkyv"))
    }

    /// Revalidates the object slot at the ingest boundary and repairs it: a
    /// conflicting, malformed, or unreadable entry is quarantined as evidence
    /// and replaced by the verified bytes under the same content address.
    fn reconcile_object(&self, digest: &str, bytes: &[u8]) -> io::Result<()> {
        #[cfg(unix)]
        let dir = self.open_shard_dir("objects", &digest[..2], false)?;
        #[cfg(unix)]
        let existing = read_bounded_at(&dir, digest, MAX_ARTIFACT_BYTES);
        #[cfg(not(unix))]
        let path = self.object_path(digest);
        #[cfg(not(unix))]
        let existing = read_bounded(&path, MAX_ARTIFACT_BYTES);
        match existing {
            Ok(existing) if existing == bytes => return Ok(()),
            Err(e) if e.kind() != io::ErrorKind::InvalidData => return Err(e),
            _ => self.quarantine_object(digest)?,
        }
        #[cfg(unix)]
        let published = publish_immutable_at(&dir, digest, bytes)?;
        #[cfg(not(unix))]
        let published = publish_immutable(&path, bytes)?;
        if !published {
            return Err(invalid_data("artifact changed during repair"));
        }
        Ok(())
    }

    fn reconcile_index(&self, digest: &str, encoded: &[u8], length: u64) -> io::Result<()> {
        #[cfg(unix)]
        let dir = self.open_shard_dir("indexes", &digest[..2], false)?;
        #[cfg(unix)]
        let existing = read_artifact_index_at(&dir, &format!("{digest}.rkyv"));
        #[cfg(not(unix))]
        let path = self.index_path(digest);
        #[cfg(not(unix))]
        let existing = read_artifact_index(&path);
        match existing {
            Ok(index)
                if validate_artifact_index(&index, digest).is_ok() && index.length == length =>
            {
                return Ok(());
            }
            Err(e) if e.kind() != io::ErrorKind::InvalidData => return Err(e),
            _ => self.quarantine_index(digest)?,
        }
        #[cfg(unix)]
        let published = publish_immutable_at(&dir, &format!("{digest}.rkyv"), encoded)?;
        #[cfg(not(unix))]
        let published = publish_immutable(&path, encoded)?;
        if !published {
            return Err(invalid_data("index changed during repair"));
        }
        Ok(())
    }

    fn quarantine_object(&self, digest: &str) -> io::Result<()> {
        #[cfg(unix)]
        {
            let source = self.open_shard_dir("objects", &digest[..2], false)?;
            let destination =
                self.open_shard_dir_under(QUARANTINE_DIR, "objects", &digest[..2], true)?;
            return quarantine_no_clobber_at(&source, digest, &destination, digest);
        }
        #[cfg(not(unix))]
        {
            let destination = self
                .root
                .join(QUARANTINE_DIR)
                .join("objects")
                .join(&digest[..2])
                .join(digest);
            quarantine_no_clobber(&self.object_path(digest), &destination)
        }
    }

    /// Moves a corrupt index out of the live slot, preserving it as
    /// quarantine evidence under the same content address.
    fn finish_pin(&self, digest: &str, reader: File, exclusive: bool) -> io::Result<()> {
        let _writer = if exclusive {
            reader
        } else {
            drop(reader);
            self.lock_shard(digest, true)?
        };
        #[cfg(unix)]
        let index_result = read_artifact_index_at(
            &self.open_shard_dir("indexes", &digest[..2], false)?,
            &format!("{digest}.rkyv"),
        );
        #[cfg(not(unix))]
        let index_result = read_artifact_index(&self.index_path(digest));
        let index = match index_result {
            Ok(index) => index,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.quarantine_failed_pin_locked(digest)?;
                return Err(invalid_data("pinned artifact index disappeared"));
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                self.quarantine_failed_pin_locked(digest)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = validate_artifact_index(&index, digest) {
            self.quarantine_failed_pin_locked(digest)?;
            return Err(error);
        }

        #[cfg(unix)]
        let object_result = read_bounded_at(
            &self.open_shard_dir("objects", &digest[..2], false)?,
            digest,
            MAX_ARTIFACT_BYTES,
        );
        #[cfg(not(unix))]
        let object_result = read_bounded(&self.object_path(digest), MAX_ARTIFACT_BYTES);
        let bytes = match object_result {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.quarantine_failed_pin_locked(digest)?;
                return Err(invalid_data("pinned artifact object disappeared"));
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                self.quarantine_failed_pin_locked(digest)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            self.quarantine_failed_pin_locked(digest)?;
            return Err(invalid_data("pinned artifact changed during its lifetime"));
        }
        if u64::try_from(bytes.len()).ok() != Some(index.length) {
            self.quarantine_failed_pin_locked(digest)?;
            return Err(invalid_data(
                "pinned artifact index changed during its lifetime",
            ));
        }
        drop(_writer);
        Ok(())
    }

    fn quarantine_after_failed_pin(
        &self,
        digest: &str,
        reader: File,
        exclusive: bool,
    ) -> io::Result<()> {
        if exclusive {
            let result = self.quarantine_failed_pin_locked(digest);
            drop(reader);
            result
        } else {
            drop(reader);
            self.quarantine_failed_pin(digest)
        }
    }

    fn quarantine_failed_pin_locked(&self, digest: &str) -> io::Result<()> {
        #[cfg(unix)]
        let index_result = read_artifact_index_at(
            &self.open_shard_dir("indexes", &digest[..2], false)?,
            &format!("{digest}.rkyv"),
        );
        #[cfg(not(unix))]
        let index_path = self.index_path(digest);
        #[cfg(not(unix))]
        let index_result = read_artifact_index(&index_path);
        let index = match index_result {
            Ok(index) => index,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                return self.quarantine_index(digest);
            }
            Err(error) => return Err(error),
        };
        if validate_artifact_index(&index, digest).is_err() {
            return self.quarantine_index(digest);
        }
        #[cfg(unix)]
        let object_result = read_bounded_at(
            &self.open_shard_dir("objects", &digest[..2], false)?,
            digest,
            MAX_ARTIFACT_BYTES,
        );
        #[cfg(not(unix))]
        let object_result = read_bounded(&self.object_path(digest), MAX_ARTIFACT_BYTES);
        let bytes = match object_result {
            Ok(bytes) => bytes,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.kind() == io::ErrorKind::InvalidData =>
            {
                return self.quarantine_object(digest);
            }
            Err(error) => return Err(error),
        };
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            return self.quarantine_object(digest);
        }
        if u64::try_from(bytes.len()).ok() != Some(index.length) {
            return self.quarantine_index(digest);
        }
        Ok(())
    }
    fn quarantine_failed_pin(&self, digest: &str) -> io::Result<()> {
        let _writer = self.lock_shard(digest, true)?;
        self.quarantine_failed_pin_locked(digest)
    }

    fn quarantine_index(&self, digest: &str) -> io::Result<()> {
        #[cfg(unix)]
        {
            let source = self.open_shard_dir("indexes", &digest[..2], false)?;
            let destination =
                self.open_shard_dir_under(QUARANTINE_DIR, "indexes", &digest[..2], true)?;
            let name = format!("{digest}.rkyv");
            return quarantine_no_clobber_at(&source, &name, &destination, &name);
        }
        #[cfg(not(unix))]
        {
            let destination = self
                .root
                .join(QUARANTINE_DIR)
                .join("indexes")
                .join(&digest[..2])
                .join(format!("{digest}.rkyv"));
            quarantine_no_clobber(&self.index_path(digest), &destination)
        }
    }
}

#[must_use = "an artifact pin revalidates its live entry when released"]
pub struct ArtifactPin {
    root: PathBuf,
    #[cfg(unix)]
    root_dir: Arc<File>,
    digest: String,
    bytes: Vec<u8>,
    reader: Option<File>,
    exclusive: bool,
    completed: bool,
}

impl ArtifactPin {
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn verify(&mut self) -> io::Result<()> {
        if self.completed {
            return Ok(());
        }
        let store = ArtifactStore {
            root: self.root.clone(),
            remote: None,
            #[cfg(unix)]
            root_dir: Arc::clone(&self.root_dir),
        };
        let result = (|| {
            #[cfg(unix)]
            let index = read_artifact_index_at(
                &store.open_shard_dir("indexes", &self.digest[..2], false)?,
                &format!("{}.rkyv", self.digest),
            )?;
            #[cfg(not(unix))]
            let index = read_artifact_index(&store.index_path(&self.digest))?;
            validate_artifact_index(&index, &self.digest)?;
            #[cfg(unix)]
            let bytes = read_bounded_at(
                &store.open_shard_dir("objects", &self.digest[..2], false)?,
                &self.digest,
                MAX_ARTIFACT_BYTES,
            )?;
            #[cfg(not(unix))]
            let bytes = read_bounded(&store.object_path(&self.digest), MAX_ARTIFACT_BYTES)?;
            if blake3::hash(&bytes).to_hex().as_str() != self.digest {
                return Err(invalid_data("pinned artifact changed during its lifetime"));
            }
            if u64::try_from(bytes.len()).ok() != Some(index.length) {
                return Err(invalid_data(
                    "pinned artifact index changed during its lifetime",
                ));
            }
            Ok(())
        })();
        if let Err(ref error) = result {
            tracing::error!(digest = %self.digest, %error, "artifact pin verification failed");
            let _ = self.verify_and_release();
        }
        result
    }

    pub fn finish(mut self) -> io::Result<Vec<u8>> {
        self.verify_and_release()?;
        Ok(std::mem::take(&mut self.bytes))
    }

    pub(crate) fn release_without_verifying(mut self) {
        self.release_pin();
    }

    fn release_pin(&mut self) {
        self.reader.take();
        self.completed = true;
    }

    fn verify_and_release(&mut self) -> io::Result<()> {
        if self.completed {
            return Ok(());
        }
        if self.reader.is_none() {
            self.completed = true;
            return Ok(());
        }
        let reader = self.reader.take().expect("pin checked above");
        let result = ArtifactStore {
            root: self.root.clone(),
            remote: None,
            #[cfg(unix)]
            root_dir: Arc::clone(&self.root_dir),
        }
        .finish_pin(&self.digest, reader, self.exclusive);
        self.completed = true;
        result
    }
}

impl Drop for ArtifactPin {
    fn drop(&mut self) {
        if self.exclusive {
            self.release_pin();
            return;
        }
        if let Err(error) = self.verify_and_release() {
            tracing::error!(digest = %self.digest, %error, "artifact verification failed on drop");
        }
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

#[cfg(not(unix))]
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

#[cfg(not(unix))]
fn create_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_input("artifact path has no parent directory"))?;
    fs::create_dir_all(parent)
}

#[cfg(unix)]
fn open_directory_at(parent: &File, name: &str, create: bool) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    use rustix::io::Errno;

    if create {
        match mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => (),
            Err(error) => return Err(error.into()),
        }
    }
    let descriptor = openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| match error {
        Errno::LOOP | Errno::NOTDIR => invalid_data("artifact store path is not a real directory"),
        _ => error.into(),
    })?;
    Ok(File::from(descriptor))
}

#[cfg(unix)]
fn publish_immutable_at(parent: &File, name: &str, bytes: &[u8]) -> io::Result<bool> {
    use rustix::fs::{AtFlags, Mode, OFlags, linkat, openat, unlinkat};
    use rustix::io::Errno;

    let staged_name = format!(".stage-{}", uuid::Uuid::new_v4());
    let descriptor = openat(
        parent,
        staged_name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let mut staged = File::from(descriptor);
    let result = (|| {
        staged.write_all(bytes)?;
        staged.sync_all()?;
        drop(staged);
        match linkat(parent, staged_name.as_str(), parent, name, AtFlags::empty()) {
            Ok(()) => {
                parent.sync_all()?;
                Ok(true)
            }
            Err(Errno::EXIST) => Ok(false),
            Err(error) => Err(error.into()),
        }
    })();
    let cleanup = unlinkat(parent, staged_name.as_str(), AtFlags::empty());
    if let Err(error) = cleanup {
        if error != Errno::NOENT && result.is_ok() {
            return Err(error.into());
        }
    }
    result
}

#[cfg(unix)]
fn read_bounded_at(parent: &File, name: &str, limit: usize) -> io::Result<Vec<u8>> {
    use rustix::fs::{FileType, Mode, OFlags, fstat, openat};
    use rustix::io::Errno;

    let maximum =
        u64::try_from(limit).map_err(|_| invalid_input("read limit is not representable"))?;
    let descriptor = openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| match error {
        Errno::NOENT => io::Error::from(error),
        Errno::LOOP => invalid_data("store entry is a symbolic link"),
        _ => error.into(),
    })?;
    let metadata = fstat(&descriptor)?;
    if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
        return Err(invalid_data("store entry is not a regular file"));
    }
    let length = u64::try_from(metadata.st_size)
        .map_err(|_| invalid_data("store entry length is not representable"))?;
    if length > maximum {
        return Err(invalid_data(
            "store entry exceeds its configured size limit",
        ));
    }
    let capacity = usize::try_from(length)
        .map_err(|_| invalid_data("store entry length is not representable"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve(capacity)
        .map_err(|_| io::Error::other("could not reserve bounded read buffer"))?;
    let read_limit = maximum
        .checked_add(1)
        .ok_or_else(|| invalid_input("read limit is not representable"))?;
    File::from(descriptor)
        .take(read_limit)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid_data(
            "store entry grew beyond its configured size limit",
        ));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn read_artifact_index_at(parent: &File, name: &str) -> io::Result<ArtifactIndex> {
    let bytes = read_bounded_at(parent, name, MAX_INDEX_BYTES)?;
    rkyv::from_bytes::<ArtifactIndex, rkyv::rancor::Error>(&bytes)
        .map_err(|_| invalid_data("artifact index failed rkyv validation"))
}

#[cfg(unix)]
fn quarantine_no_clobber_at(
    source_parent: &File,
    source_name: &str,
    destination_parent: &File,
    destination_name: &str,
) -> io::Result<()> {
    use rustix::fs::{AtFlags, linkat, unlinkat};
    use rustix::io::Errno;

    match linkat(
        source_parent,
        source_name,
        destination_parent,
        destination_name,
        AtFlags::empty(),
    ) {
        Ok(()) | Err(Errno::EXIST) => {
            match unlinkat(source_parent, source_name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => Ok(()),
                Err(error) => Err(error.into()),
            }
        }
        Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let maximum =
        u64::try_from(limit).map_err(|_| invalid_input("read limit is not representable"))?;
    #[cfg(unix)]
    let (file, length) = {
        use rustix::fs::{FileType, Mode, OFlags, fstat, open};
        use rustix::io::Errno;

        let descriptor = open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| match error {
            Errno::NOENT => io::Error::from(error),
            Errno::LOOP => invalid_data("store entry is a symbolic link"),
            _ => io::Error::from(error),
        })?;
        let metadata = fstat(&descriptor)?;
        if FileType::from_raw_mode(metadata.st_mode) != FileType::RegularFile {
            return Err(invalid_data("store entry is not a regular file"));
        }
        let length = u64::try_from(metadata.st_size)
            .map_err(|_| invalid_data("store entry length is not representable"))?;
        if length > maximum {
            return Err(invalid_data(
                "store entry exceeds its configured size limit",
            ));
        }
        (File::from(descriptor), length)
    };
    #[cfg(not(unix))]
    let (file, length) = {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_file() {
            return Err(invalid_data("store entry is not a regular file"));
        }
        let length = metadata.len();
        if length > maximum {
            return Err(invalid_data(
                "store entry exceeds its configured size limit",
            ));
        }
        (OpenOptions::new().read(true).open(path)?, length)
    };

    let capacity = usize::try_from(length)
        .map_err(|_| invalid_data("store entry length is not representable"))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve(capacity)
        .map_err(|_| io::Error::other("could not reserve bounded read buffer"))?;
    let read_limit = maximum
        .checked_add(1)
        .ok_or_else(|| invalid_input("read limit is not representable"))?;
    file.take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid_data(
            "store entry grew beyond its configured size limit",
        ));
    }
    Ok(bytes)
}

/// Preserves a corrupt entry as quarantine evidence without clobbering an
/// earlier quarantine of the same content address (first corruption wins),
/// then clears the live slot so the address can be re-ingested. Concurrent
/// quarantiners are idempotent: a missing source or destination means the
/// evidence is already preserved.
#[cfg(not(unix))]
fn quarantine_no_clobber(source: &Path, destination: &Path) -> io::Result<()> {
    create_parent(destination)?;
    match fs::hard_link(source, destination) {
        Ok(()) => remove_file_if_exists(source),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => remove_file_if_exists(source),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(not(unix))]
fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
