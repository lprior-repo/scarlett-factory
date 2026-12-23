//! Exact-input cache for previously independently verified evidence.
//!
//! The cache is an optimization record, not an attestation or a verification
//! gate. Call [`VerificationCache::record_after_verification`] only after the
//! independent verifier has accepted the evidence, and keep publication gates
//! tied to that verifier's result and the current tree.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rkyv::{Archive, Deserialize, Serialize};

use super::{
    ArtifactStore, MAX_ARTIFACT_BYTES,
    access::{ArtifactAccessScope, AuthorizedAccess},
    invalid_data, invalid_input, publish_immutable, read_bounded, validate_digest,
};

const CACHE_VERSION: u8 = 2;
const MAX_INPUT_FIELDS: usize = 128;
const MAX_INPUT_FIELD_BYTES: usize = 4096;
const MAX_INPUTS_BYTES: usize = 64 * 1024;
const MAX_CACHE_INDEX_BYTES: usize = MAX_INPUTS_BYTES + 16 * 1024;

/// Exact immutable inputs that determine an independent verification result.
///
/// `tree`, `compiler`, and `policy` are retained byte-for-byte. Extra named
/// inputs (such as dependency locks or verifier configuration) are sorted by
/// name, with duplicates rejected, so equivalent maps have one cache key.
#[derive(Archive, Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct VerificationInputs {
    tree: String,
    compiler: String,
    policy: String,
    additional: Vec<(String, String)>,
}

impl VerificationInputs {
    /// Constructs a bounded key, including any additional immutable inputs.
    pub fn new(
        tree: impl AsRef<str>,
        compiler: impl AsRef<str>,
        policy: impl AsRef<str>,
        additional: impl IntoIterator<Item = (String, String)>,
    ) -> io::Result<Self> {
        validate_field(tree.as_ref())?;
        validate_field(compiler.as_ref())?;
        validate_field(policy.as_ref())?;
        let mut fields = additional.into_iter();
        let mut additional = Vec::new();
        additional
            .try_reserve(MAX_INPUT_FIELDS)
            .map_err(|_| io::Error::other("could not reserve verification input fields"))?;
        let mut total = tree
            .as_ref()
            .len()
            .checked_add(compiler.as_ref().len())
            .and_then(|size| size.checked_add(policy.as_ref().len()))
            .ok_or_else(|| invalid_input("verification input size overflow"))?;
        for (name, value) in fields.by_ref().take(MAX_INPUT_FIELDS) {
            validate_field(&name)?;
            validate_field(&value)?;
            total = total
                .checked_add(name.len())
                .and_then(|size| size.checked_add(value.len()))
                .ok_or_else(|| invalid_input("verification input size overflow"))?;
            if total > MAX_INPUTS_BYTES {
                return Err(invalid_input("verification inputs exceed their size limit"));
            }
            additional.push((name, value));
        }
        if fields.next().is_some() {
            return Err(invalid_input("too many verification input fields"));
        }
        additional.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        if additional.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(invalid_input("duplicate verification input name"));
        }

        let inputs = Self {
            tree: tree.as_ref().to_owned(),
            compiler: compiler.as_ref().to_owned(),
            policy: policy.as_ref().to_owned(),
            additional,
        };
        inputs.validate()?;
        Ok(inputs)
    }

    /// Returns the canonical lowercase BLAKE3 cache key.
    pub fn key(&self) -> io::Result<String> {
        self.validate()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"scarlett-verification-inputs-v1");
        hasher.update(&[0]);
        update_field(&mut hasher, &self.tree)?;
        update_field(&mut hasher, &self.compiler)?;
        update_field(&mut hasher, &self.policy)?;
        for (name, value) in &self.additional {
            update_field(&mut hasher, name)?;
            update_field(&mut hasher, value)?;
        }
        Ok(hasher.finalize().to_hex().to_string())
    }

    fn validate(&self) -> io::Result<()> {
        if self.additional.len() > MAX_INPUT_FIELDS {
            return Err(invalid_data(
                "verification input field count exceeds its limit",
            ));
        }
        validate_field(&self.tree)?;
        validate_field(&self.compiler)?;
        validate_field(&self.policy)?;
        let mut total = self
            .tree
            .len()
            .checked_add(self.compiler.len())
            .and_then(|value| value.checked_add(self.policy.len()))
            .ok_or_else(|| invalid_input("verification input size overflow"))?;
        for (name, value) in &self.additional {
            validate_field(name)?;
            validate_field(value)?;
            total = total
                .checked_add(name.len())
                .and_then(|size| size.checked_add(value.len()))
                .ok_or_else(|| invalid_input("verification input size overflow"))?;
        }
        if total > MAX_INPUTS_BYTES {
            return Err(invalid_input("verification inputs exceed their size limit"));
        }
        if self
            .additional
            .windows(2)
            .any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(invalid_data("verification input fields are not canonical"));
        }
        Ok(())
    }
}

/// Evidence previously recorded after an independent verifier accepted exact inputs.
/// This cache record is not itself a current verification or publish authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedEvidence {
    input_key: String,
    artifact_digest: String,
    bytes: Vec<u8>,
}

impl CachedEvidence {
    /// Returns the exact-input key this evidence is associated with.
    pub fn input_key(&self) -> &str {
        &self.input_key
    }

    /// Returns the content-addressed evidence digest.
    pub fn artifact_digest(&self) -> &str {
        &self.artifact_digest
    }

    /// Returns evidence bytes after the artifact store independently rechecked
    /// their BLAKE3 digest and bounded length.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Archive, Deserialize, Serialize)]
struct CacheIndex {
    version: u8,
    scope_key: [u8; 32],
    input_key: String,
    inputs: VerificationInputs,
    evidence_digest: String,
}

/// A tree-based cache of evidence recorded after independent verification.
pub struct VerificationCache {
    root: PathBuf,
    artifacts: ArtifactStore,
}

impl VerificationCache {
    /// Opens (creating as needed) a cache rooted at `root`.
    pub fn open(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root.join("entries"))?;
        let artifacts = ArtifactStore::open(&root.join("evidence"))?;
        Ok(Self {
            root: fs::canonicalize(root)?,
            artifacts,
        })
    }

    /// Opens a cache and immutably pins its evidence store to the trusted supervisor authority.
    pub fn open_with_trusted_caller_authority(
        root: &Path,
        trusted_public_key: &[u8],
    ) -> io::Result<Self> {
        fs::create_dir_all(root.join("entries"))?;
        let artifacts = ArtifactStore::initialize_with_trusted_caller_authority(
            &root.join("evidence"),
            trusted_public_key,
        )?;
        Ok(Self {
            root: fs::canonicalize(root)?,
            artifacts,
        })
    }

    /// Validates a signed caller binding using the cache evidence store's pinned authority.
    pub fn authorize_signed_binding(root: &Path, binding: &[u8]) -> io::Result<AuthorizedAccess> {
        let artifacts = ArtifactStore::open(&root.join("evidence"))?;
        artifacts.authorize_signed_binding(binding)
    }

    /// Looks up prior evidence for exactly these immutable inputs.
    ///
    /// A cache hit only returns the previously recorded evidence; consumers
    /// must still enforce their current-tree and independent-verification
    /// publication contract. A changed tree, compiler, policy, or extra input
    /// necessarily selects a different entry. Corrupt indexes fail closed and
    /// are quarantined so independent verification can repopulate the cache.
    pub fn get(
        &self,
        inputs: &VerificationInputs,
        access: &AuthorizedAccess,
    ) -> io::Result<Option<CachedEvidence>> {
        let input_key = inputs.key()?;
        let cache_key = scoped_cache_key(access.scope(), &input_key);
        let path = self.entry_path(&cache_key);
        let _reader = match self.lock_shard(&cache_key, false) {
            Ok(reader) => reader,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let index = match read_cache_index(&path) {
            Ok(index) => index,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                drop(_reader);
                self.quarantine_if_corrupt_index(inputs, access.scope(), &cache_key)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = validate_cache_index(&index, inputs, access.scope(), &input_key) {
            drop(_reader);
            self.quarantine_if_corrupt_index(inputs, access.scope(), &cache_key)?;
            return Err(error);
        }
        let bytes = match self.artifacts.pin_scoped(&index.evidence_digest, access) {
            Ok(pin) => match pin.finish() {
                Ok(bytes) => bytes,
                Err(error) => {
                    drop(_reader);
                    self.invalidate_entry(&cache_key, &index.evidence_digest)?;
                    return Err(error);
                }
            },
            Err(error) => {
                drop(_reader);
                self.invalidate_entry(&cache_key, &index.evidence_digest)?;
                return Err(error);
            }
        };
        Ok(Some(CachedEvidence {
            input_key,
            artifact_digest: index.evidence_digest,
            bytes,
        }))
    }

    /// Stores evidence only after the caller's independent verifier accepted it.
    ///
    /// The content-addressed bytes and checked immutable index are persisted.
    /// Conflicting evidence for the same exact inputs is an integrity error.
    /// This method intentionally does not run or replace the independent
    /// verifier; the call site is responsible for that precondition.
    pub fn record_after_verification(
        &self,
        inputs: &VerificationInputs,
        evidence: &[u8],
        access: &AuthorizedAccess,
    ) -> io::Result<CachedEvidence> {
        if evidence.len() > MAX_ARTIFACT_BYTES {
            return Err(invalid_input(
                "verification evidence exceeds its size limit",
            ));
        }
        let input_key = inputs.key()?;
        let evidence_digest = self.artifacts.put_scoped(access, evidence)?;
        let cache_key = scoped_cache_key(access.scope(), &input_key);
        let index = CacheIndex {
            version: CACHE_VERSION,
            scope_key: access.scope().key(),
            input_key: input_key.clone(),
            inputs: inputs.clone(),
            evidence_digest: evidence_digest.clone(),
        };
        let encoded = encode_cache_index(&index)?;
        let path = self.entry_path(&cache_key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let _writer = self.lock_shard(&cache_key, true)?;
        if !publish_immutable(&path, &encoded)? {
            let existing = match read_cache_index(&path) {
                Ok(existing) => {
                    match validate_cache_index(&existing, inputs, access.scope(), &input_key) {
                        Ok(()) => Some(existing),
                        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                            self.quarantine_entry_index(&cache_key)?;
                            None
                        }
                        Err(error) => return Err(error),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    self.quarantine_entry_index(&cache_key)?;
                    None
                }
                Err(error) => return Err(error),
            };
            if let Some(existing) = existing {
                if existing.evidence_digest != evidence_digest {
                    return Err(invalid_data(
                        "conflicting evidence for identical verification inputs",
                    ));
                }
            } else if !publish_immutable(&path, &encoded)? {
                return Err(invalid_data(
                    "verification cache index changed during repair",
                ));
            }
        }
        let pin = match self.artifacts.pin_scoped(&evidence_digest, access) {
            Ok(pin) => pin,
            Err(error) => {
                drop(_writer);
                self.invalidate_entry(&cache_key, &evidence_digest)?;
                return Err(error);
            }
        };
        let bytes = match pin.finish() {
            Ok(bytes) => bytes,
            Err(error) => {
                drop(_writer);
                self.invalidate_entry(&cache_key, &evidence_digest)?;
                return Err(error);
            }
        };
        Ok(CachedEvidence {
            input_key,
            artifact_digest: evidence_digest,
            bytes,
        })
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.root
            .join("entries")
            .join(&key[..2])
            .join(format!("{key}.rkyv"))
    }

    fn quarantine_entry_path(&self, key: &str) -> PathBuf {
        self.root
            .join("quarantine")
            .join("entries")
            .join(&key[..2])
            .join(format!("{key}.rkyv"))
    }

    fn lock_shard(&self, key: &str, write: bool) -> io::Result<fs::File> {
        let path = self.root.join("entries").join(&key[..2]);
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

    fn invalidate_entry(&self, key: &str, evidence_digest: &str) -> io::Result<()> {
        let _writer = self.lock_shard(key, true)?;
        match read_cache_index(&self.entry_path(key)) {
            Ok(index) if index.evidence_digest == evidence_digest => {
                self.quarantine_entry_index(key)
            }
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                self.quarantine_entry_index(key)
            }
            Err(error) => Err(error),
        }
    }

    fn quarantine_entry_index(&self, key: &str) -> io::Result<()> {
        quarantine_index_no_clobber(&self.entry_path(key), &self.quarantine_entry_path(key))
    }

    fn quarantine_if_corrupt_index(
        &self,
        inputs: &VerificationInputs,
        scope: &ArtifactAccessScope,
        key: &str,
    ) -> io::Result<()> {
        let _writer = self.lock_shard(key, true)?;
        match read_cache_index(&self.entry_path(key)) {
            Ok(index) => match validate_cache_index(&index, inputs, scope, &inputs.key()?) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    self.quarantine_entry_index(key)
                }
                Err(error) => Err(error),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                self.quarantine_entry_index(key)
            }
            Err(error) => Err(error),
        }
    }
}

fn quarantine_index_no_clobber(source: &Path, destination: &Path) -> io::Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| invalid_input("verification cache quarantine path has no parent"))?;
    fs::create_dir_all(parent)?;
    match fs::hard_link(source, destination) {
        Ok(()) => remove_file_if_exists(source),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => remove_file_if_exists(source),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn encode_cache_index(index: &CacheIndex) -> io::Result<Vec<u8>> {
    let encoded = rkyv::to_bytes::<rkyv::rancor::Error>(index)
        .map_err(|_| io::Error::other("could not encode verification cache index"))?;
    if encoded.len() > MAX_CACHE_INDEX_BYTES {
        return Err(invalid_input(
            "encoded verification cache index exceeds its size limit",
        ));
    }
    Ok(encoded.to_vec())
}

fn update_field(hasher: &mut blake3::Hasher, value: &str) -> io::Result<()> {
    let length = u64::try_from(value.len())
        .map_err(|_| invalid_input("verification input length is not representable"))?;
    hasher.update(&length.to_le_bytes());
    hasher.update(value.as_bytes());
    Ok(())
}

fn read_cache_index(path: &Path) -> io::Result<CacheIndex> {
    let bytes = read_bounded(path, MAX_CACHE_INDEX_BYTES)?;
    rkyv::from_bytes::<CacheIndex, rkyv::rancor::Error>(&bytes)
        .map_err(|_| invalid_data("verification cache index failed rkyv validation"))
}

fn validate_cache_index(
    index: &CacheIndex,
    inputs: &VerificationInputs,
    scope: &ArtifactAccessScope,
    input_key: &str,
) -> io::Result<()> {
    if index.version != CACHE_VERSION || index.scope_key != scope.key() {
        return Err(invalid_data("unsupported verification cache index version"));
    }
    let indexed_key = index
        .inputs
        .key()
        .map_err(|_| invalid_data("verification cache index contains invalid inputs"))?;
    if index.input_key != input_key || indexed_key != index.input_key || index.inputs != *inputs {
        return Err(invalid_data(
            "verification cache index does not match its exact inputs",
        ));
    }
    validate_digest(&index.evidence_digest)
        .map_err(|_| invalid_data("verification cache index contains an invalid evidence digest"))
}

fn scoped_cache_key(scope: &ArtifactAccessScope, input_key: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"scarlett-verification-cache-scope\0");
    hasher.update(&scope.key());
    hasher.update(input_key.as_bytes());
    hasher.finalize().to_hex().to_string()
}

fn validate_field(field: &str) -> io::Result<()> {
    if field.is_empty() || field.len() > MAX_INPUT_FIELD_BYTES {
        return Err(invalid_input(
            "verification input field is empty or too long",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{VerificationCache, VerificationInputs};
    use crate::artifacts::access::{ArtifactAccessScope, AuthorizedAccess};
    use ring::signature::KeyPair;
    use std::io;
    fn test_access(
        cache: &VerificationCache,
        tenant: &str,
        resource: &str,
    ) -> io::Result<AuthorizedAccess> {
        let scope = ArtifactAccessScope::new(tenant, resource)?;
        let signature =
            test_signing_key()?.sign(&super::super::access::signed_scope_payload(&scope));
        let binding = super::super::access::encode_signed_binding(&scope, signature.as_ref())?;
        cache.artifacts.authorize_signed_binding(&binding)
    }

    fn test_signing_key() -> io::Result<ring::signature::Ed25519KeyPair> {
        ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))
    }
    #[test]
    fn cache_reuses_only_exact_immutable_inputs() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let signing_key = test_signing_key()?;
        let cache = VerificationCache::open_with_trusted_caller_authority(
            directory.path(),
            signing_key.public_key().as_ref(),
        )?;
        let access = test_access(&cache, "tenant-a", "repository-1")?;
        let approved_patch = b"approved patch v1";
        let approved_artifact = blake3::hash(approved_patch).to_hex().to_string();
        let original = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                ("artifact".to_owned(), approved_artifact.clone()),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-a".to_owned()),
                ("required_tests".to_owned(), "test_a,test_b".to_owned()),
            ],
        )?;
        assert!(cache.get(&original, &access)?.is_none());

        let recorded = cache.record_after_verification(&original, b"accepted evidence", &access)?;
        let reused = cache.get(&original, &access)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "recorded verification evidence was not reused",
            )
        })?;
        assert_eq!(reused, recorded);
        assert_eq!(reused.bytes(), b"accepted evidence");

        let changed_tree = VerificationInputs::new(
            "tree-b",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                ("artifact".to_owned(), approved_artifact.clone()),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-a".to_owned()),
            ],
        )?;
        let changed_toolchain = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.81.0",
            "policy-1",
            [
                ("artifact".to_owned(), approved_artifact.clone()),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-a".to_owned()),
            ],
        )?;
        let changed_policy = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-2",
            [
                ("artifact".to_owned(), approved_artifact.clone()),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-a".to_owned()),
            ],
        )?;
        let changed_dependency = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                ("artifact".to_owned(), approved_artifact.clone()),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-b".to_owned()),
            ],
        )?;
        let changed_approved_bytes = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                (
                    "artifact".to_owned(),
                    blake3::hash(b"approved patch v2").to_hex().to_string(),
                ),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-a".to_owned()),
                ("required_tests".to_owned(), "test_a,test_b".to_owned()),
            ],
        )?;
        let changed_test_manifest = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                ("artifact".to_owned(), approved_artifact.clone()),
                ("base".to_owned(), "commit-a".to_owned()),
                ("lockfile".to_owned(), "lock-a".to_owned()),
                ("required_tests".to_owned(), "test_a,test_c".to_owned()),
            ],
        )?;
        assert!(cache.get(&changed_tree, &access)?.is_none());
        assert!(cache.get(&changed_toolchain, &access)?.is_none());
        assert!(cache.get(&changed_policy, &access)?.is_none());
        assert!(cache.get(&changed_dependency, &access)?.is_none());
        assert!(cache.get(&changed_approved_bytes, &access)?.is_none());
        assert!(cache.get(&changed_test_manifest, &access)?.is_none());
        Ok(())
    }

    #[test]
    fn cache_entries_and_artifact_reads_are_isolated_by_tenant() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let signing_key = test_signing_key()?;
        let cache = VerificationCache::open_with_trusted_caller_authority(
            directory.path(),
            signing_key.public_key().as_ref(),
        )?;
        let owner = test_access(&cache, "tenant-a", "repository-1")?;
        let other_tenant = test_access(&cache, "tenant-b", "repository-1")?;
        let same_tenant_other_resource = test_access(&cache, "tenant-a", "repository-2")?;
        let inputs = VerificationInputs::new("tree", "compiler", "policy", [])?;
        let stored =
            cache.record_after_verification(&inputs, b"tenant-a private evidence", &owner)?;

        assert_eq!(
            cache.get(&inputs, &owner)?.map(|entry| entry.bytes),
            Some(b"tenant-a private evidence".to_vec())
        );
        assert!(cache.get(&inputs, &other_tenant)?.is_none());
        assert!(cache.get(&inputs, &same_tenant_other_resource)?.is_none());

        let owner_key = super::scoped_cache_key(owner.scope(), stored.input_key());
        let other_key = super::scoped_cache_key(other_tenant.scope(), stored.input_key());
        let owner_index = cache.entry_path(&owner_key);
        let other_index = cache.entry_path(&other_key);
        std::fs::create_dir_all(
            other_index
                .parent()
                .ok_or_else(|| io::Error::other("cross-tenant cache index has no parent"))?,
        )?;
        std::fs::copy(&owner_index, &other_index)?;
        let error = cache
            .get(&inputs, &other_tenant)
            .err()
            .ok_or_else(|| io::Error::other("cache served a copied cross-tenant index"))?;
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!other_index.exists());

        let authority = test_signing_key()?;
        let evidence_store = super::ArtifactStore::open_with_trusted_caller_authority(
            &directory.path().join("evidence"),
            authority.public_key().as_ref(),
        )?;
        for unauthorized in [&other_tenant, &same_tenant_other_resource] {
            let error = evidence_store
                .get_scoped(stored.artifact_digest(), unauthorized)
                .err()
                .ok_or_else(|| io::Error::other("cross-scope artifact read succeeded"))?;
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
        Ok(())
    }

    #[test]
    fn quarantines_corrupt_index_and_recovers_after_independent_verification() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let signing_key = test_signing_key()?;
        let cache = VerificationCache::open_with_trusted_caller_authority(
            directory.path(),
            signing_key.public_key().as_ref(),
        )?;
        let access = test_access(&cache, "tenant-a", "repository-1")?;
        let inputs = VerificationInputs::new("tree", "compiler", "policy", [])?;
        let pinned =
            cache.record_after_verification(&inputs, b"original accepted evidence", &access)?;
        let cache_key = super::scoped_cache_key(access.scope(), pinned.input_key());
        let index_path = cache.entry_path(&cache_key);
        let quarantine_path = cache.quarantine_entry_path(&cache_key);
        let corrupt_index = b"corrupted cache index";
        std::fs::write(&index_path, corrupt_index)?;

        let error = cache
            .get(&inputs, &access)
            .err()
            .ok_or_else(|| io::Error::other("cache served evidence from a corrupt index"))?;
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!index_path.exists());
        assert_eq!(std::fs::read(&quarantine_path)?, corrupt_index);
        assert_eq!(pinned.bytes(), b"original accepted evidence");
        assert_eq!(
            cache
                .artifacts
                .get_scoped(pinned.artifact_digest(), &access)?,
            b"original accepted evidence"
        );
        assert!(cache.get(&inputs, &access)?.is_none());

        let recovered = cache.record_after_verification(
            &inputs,
            b"new independently accepted evidence",
            &access,
        )?;
        assert_ne!(recovered.artifact_digest(), pinned.artifact_digest());
        assert_eq!(
            cache.get(&inputs, &access)?.map(|evidence| evidence.bytes),
            Some(b"new independently accepted evidence".to_vec())
        );
        assert_eq!(
            cache
                .artifacts
                .get_scoped(pinned.artifact_digest(), &access)?,
            b"original accepted evidence"
        );
        assert_eq!(std::fs::read(&quarantine_path)?, corrupt_index);
        Ok(())
    }

    #[test]
    fn intact_pinned_evidence_remains_cached_without_copying_a_repair() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let signing_key = test_signing_key()?;
        let cache = VerificationCache::open_with_trusted_caller_authority(
            directory.path(),
            signing_key.public_key().as_ref(),
        )?;
        let access = test_access(&cache, "tenant-a", "repository-1")?;
        let inputs = VerificationInputs::new("tree", "compiler", "policy", [])?;
        let accepted =
            cache.record_after_verification(&inputs, b"independently verified bytes", &access)?;
        assert_eq!(
            cache.get(&inputs, &access)?.map(|entry| entry.bytes),
            Some(b"independently verified bytes".to_vec())
        );
        let cache_key = super::scoped_cache_key(access.scope(), accepted.input_key());
        assert!(cache.entry_path(&cache_key).exists());
        Ok(())
    }

    #[test]
    fn quarantines_dependent_cache_entry_when_pinned_evidence_changes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let signing_key = test_signing_key()?;
        let cache = VerificationCache::open_with_trusted_caller_authority(
            directory.path(),
            signing_key.public_key().as_ref(),
        )?;
        let access = test_access(&cache, "tenant-a", "repository-1")?;
        let inputs = VerificationInputs::new("tree", "compiler", "policy", [])?;
        let recorded = cache.record_after_verification(&inputs, b"verified evidence", &access)?;
        let object_path = cache.artifacts.object_path(recorded.artifact_digest());
        std::fs::remove_file(&object_path)?;
        std::fs::write(&object_path, b"untrusted replacement")?;

        let error = cache
            .get(&inputs, &access)
            .err()
            .ok_or_else(|| io::Error::other("cache returned evidence from a replaced artifact"))?;
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let cache_key = super::scoped_cache_key(access.scope(), recorded.input_key());
        assert!(!cache.entry_path(&cache_key).exists());
        assert!(cache.quarantine_entry_path(&cache_key).exists());
        let quarantine_path = cache
            .artifacts
            .root
            .join("quarantine/objects")
            .join(&recorded.artifact_digest()[..2])
            .join(recorded.artifact_digest());
        assert_eq!(std::fs::read(quarantine_path)?, b"untrusted replacement");
        assert!(cache.get(&inputs, &access)?.is_none());
        Ok(())
    }

    #[test]
    fn rejects_cached_evidence_with_mismatched_candidate_provenance() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let signing_key = test_signing_key()?;
        let cache = VerificationCache::open_with_trusted_caller_authority(
            directory.path(),
            signing_key.public_key().as_ref(),
        )?;
        let access = test_access(&cache, "tenant-a", "repository-1")?;
        let expected = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                (
                    "artifact".to_owned(),
                    blake3::hash(b"approved patch v1").to_hex().to_string(),
                ),
                ("required_tests".to_owned(), "test_a,test_b".to_owned()),
            ],
        )?;
        let other_candidate = VerificationInputs::new(
            "tree-a",
            "rustc -Vv: rustc 1.80.0",
            "policy-1",
            [
                (
                    "artifact".to_owned(),
                    blake3::hash(b"approved patch v2").to_hex().to_string(),
                ),
                ("required_tests".to_owned(), "test_a,test_b".to_owned()),
            ],
        )?;
        let recorded =
            cache.record_after_verification(&expected, b"evidence for patch v1", &access)?;
        let cache_key = super::scoped_cache_key(access.scope(), recorded.input_key());
        let entry_path = cache.entry_path(&cache_key);
        let mut index = super::read_cache_index(&entry_path)?;
        let valid_index = super::encode_cache_index(&index)?;
        index.inputs = other_candidate.clone();
        std::fs::write(&entry_path, super::encode_cache_index(&index)?)?;

        let error = cache.get(&expected, &access).err().ok_or_else(|| {
            io::Error::other("cache accepted evidence with a different candidate provenance")
        })?;
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        index.inputs = expected.clone();
        index.input_key = other_candidate.key()?;
        std::fs::write(&entry_path, super::encode_cache_index(&index)?)?;
        let error = cache.get(&expected, &access).err().ok_or_else(|| {
            io::Error::other("cache accepted an index key from a different candidate")
        })?;
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        std::fs::write(&entry_path, valid_index)?;
        assert!(cache.get(&expected, &access)?.is_some());
        Ok(())
    }

    #[test]
    fn canonicalizes_additional_input_order_and_rejects_duplicate_names() -> io::Result<()> {
        let first = VerificationInputs::new(
            "tree",
            "compiler",
            "policy",
            [
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "2".to_owned()),
            ],
        )?;
        let second = VerificationInputs::new(
            "tree",
            "compiler",
            "policy",
            [
                ("b".to_owned(), "2".to_owned()),
                ("a".to_owned(), "1".to_owned()),
            ],
        )?;
        assert_eq!(first.key()?, second.key()?);
        assert_eq!(
            VerificationInputs::new(
                "tree",
                "compiler",
                "policy",
                [
                    ("a".to_owned(), "1".to_owned()),
                    ("a".to_owned(), "2".to_owned())
                ],
            )
            .err()
            .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        Ok(())
    }
}
