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
    ArtifactStore, MAX_ARTIFACT_BYTES, invalid_data, invalid_input, publish_immutable,
    read_bounded, validate_digest,
};

const CACHE_VERSION: u8 = 1;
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

    /// Looks up prior evidence for exactly these immutable inputs.
    ///
    /// A cache hit only returns the previously recorded evidence; consumers
    /// must still enforce their current-tree and independent-verification
    /// publication contract. A changed tree, compiler, policy, or extra input
    /// necessarily selects a different entry.
    pub fn get(&self, inputs: &VerificationInputs) -> io::Result<Option<CachedEvidence>> {
        let input_key = inputs.key()?;
        let path = self.entry_path(&input_key);
        let index = match read_cache_index(&path) {
            Ok(index) => index,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        validate_cache_index(&index, inputs, &input_key)?;
        let bytes = self.artifacts.get(&index.evidence_digest)?;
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
    ) -> io::Result<CachedEvidence> {
        if evidence.len() > MAX_ARTIFACT_BYTES {
            return Err(invalid_input(
                "verification evidence exceeds its size limit",
            ));
        }
        let input_key = inputs.key()?;
        let evidence_digest = self.artifacts.put(evidence)?;
        let index = CacheIndex {
            version: CACHE_VERSION,
            input_key: input_key.clone(),
            inputs: inputs.clone(),
            evidence_digest: evidence_digest.clone(),
        };
        let encoded = encode_cache_index(&index)?;
        let path = self.entry_path(&input_key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if !publish_immutable(&path, &encoded)? {
            let existing = read_cache_index(&path)?;
            validate_cache_index(&existing, inputs, &input_key)?;
            if existing.evidence_digest != evidence_digest {
                return Err(invalid_data(
                    "conflicting evidence for identical verification inputs",
                ));
            }
        }
        let bytes = self.artifacts.get(&evidence_digest)?;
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
    input_key: &str,
) -> io::Result<()> {
    if index.version != CACHE_VERSION
        || index.input_key != input_key
        || index.inputs != *inputs
        || index.inputs.key()? != input_key
    {
        return Err(invalid_data(
            "verification cache index does not match its exact inputs",
        ));
    }
    validate_digest(&index.evidence_digest)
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
    use std::io;

    #[test]
    fn cache_reuses_only_exact_immutable_inputs() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let cache = VerificationCache::open(directory.path())?;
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
            ],
        )?;
        assert!(cache.get(&original)?.is_none());

        let recorded = cache.record_after_verification(&original, b"accepted evidence")?;
        let reused = cache.get(&original)?.ok_or_else(|| {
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
            ],
        )?;
        assert!(cache.get(&changed_tree)?.is_none());
        assert!(cache.get(&changed_toolchain)?.is_none());
        assert!(cache.get(&changed_policy)?.is_none());
        assert!(cache.get(&changed_dependency)?.is_none());
        assert!(cache.get(&changed_approved_bytes)?.is_none());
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
