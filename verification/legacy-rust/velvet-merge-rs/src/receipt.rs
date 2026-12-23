use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;

const RECEIPTS_ENV: &str = "SCARLETT_VERIFIED_RECEIPTS";
const PUBLIC_KEY_ENV: &str = "SCARLETT_VERIFIER_PUBLIC_KEY";
const POLICY: &str = "scarlett-cargo-v1";
const MAX_RECEIPT_BYTES: u64 = 16_384;
const SIGNATURE_BYTES: u64 = 64;
const PUBLIC_KEY_BYTES: usize = 32;
const MAX_REQUIRED_TESTS: usize = 32;

/// The closed document `scarlett-verify` signs. It mirrors the receipt that
/// `scarlett-runtime` checks before it publishes a branch.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    policy: String,
    task_id: String,
    generation: u64,
    worker_id: String,
    author_id: String,
    reviewer_id: String,
    tree: String,
    base: String,
    branch: String,
    repository: String,
    package: String,
    passed: u64,
    failed: u64,
    ignored: u64,
    approved: bool,
    toolchain: String,
    #[serde(rename = "expires")]
    _expires: i64,
    artifact_id: String,
    #[serde(default)]
    required_tests: Option<Vec<String>>,
}

/// What a receipt must be bound to before its pull request may merge.
pub struct Binding<'a> {
    pub tree: &'a str,
    pub branch: &'a str,
    /// `owner/repository` on GitHub.
    pub target: &'a str,
    /// The remote URL the merge is pushed to.
    pub origin: &'a str,
}

/// Reads receipts issued by the independent verifier.
pub struct Receipts {
    root: PathBuf,
    public_key: Vec<u8>,
}

impl Receipts {
    /// `builder_roots` are the directories a builder can write to. Evidence or
    /// a key found there could have been supplied by the author of the change.
    pub fn from_env(builder_roots: &[&Path]) -> Result<Self> {
        let root = absolute_env(RECEIPTS_ENV)?;
        if !root.is_dir() {
            return Err(anyhow!("{RECEIPTS_ENV} must name a directory"));
        }
        let key_path = absolute_env(PUBLIC_KEY_ENV)?;
        for (name, path) in [(RECEIPTS_ENV, &root), (PUBLIC_KEY_ENV, &key_path)] {
            for builder in builder_roots {
                let builder = builder.canonicalize().unwrap_or_else(|_| builder.to_path_buf());
                if overlaps(path, &builder) {
                    return Err(anyhow!("{name} must live outside {}", builder.display()));
                }
            }
        }
        if overlaps(&key_path, &root) {
            return Err(anyhow!("{PUBLIC_KEY_ENV} must live outside {RECEIPTS_ENV}"));
        }
        let public_key = fs::read(&key_path).with_context(|| format!("read {PUBLIC_KEY_ENV}"))?;
        if public_key.len() != PUBLIC_KEY_BYTES {
            return Err(anyhow!("{PUBLIC_KEY_ENV} must contain exactly {PUBLIC_KEY_BYTES} raw bytes"));
        }
        Ok(Self { root, public_key })
    }

    /// Checks the receipt for a tree and returns the base commit it was
    /// verified against, or the reason the merge must wait.
    ///
    /// The expiry is deliberately not checked. It limits how long a receipt may
    /// authorize publishing the branch; a pull request is normally reviewed and
    /// merged long after that, and the verified tree cannot change meanwhile.
    ///
    /// The task, generation, worker, package, toolchain and artifact claims were
    /// compared with the worker's lease when the branch was published. That
    /// lease is not visible here, so they only have to be present.
    ///
    /// Publishing leaves the receipt in place, but applying the same tree again,
    /// or a later patch in the same checkout, removes it. Such a pull request
    /// waits here until its tree is verified again.
    pub fn verified_base(&self, binding: &Binding<'_>) -> Result<String, String> {
        let bytes = self.read(binding.tree, "json", |size| size <= MAX_RECEIPT_BYTES)?;
        let signature = self.read(binding.tree, "sig", |size| size == SIGNATURE_BYTES)?;
        UnparsedPublicKey::new(&ED25519, &self.public_key)
            .verify(&bytes, &signature)
            .map_err(|_| "the receipt is not signed by the configured verifier".to_owned())?;
        let receipt: Receipt = serde_json::from_slice(&bytes)
            .map_err(|_| "the receipt is not a complete verification document".to_owned())?;
        let identities = [
            &receipt.task_id,
            &receipt.worker_id,
            &receipt.author_id,
            &receipt.reviewer_id,
            &receipt.package,
            &receipt.toolchain,
            &receipt.artifact_id,
        ];
        let refusal = if receipt.policy != POLICY {
            "the receipt was issued under another policy"
        } else if receipt.tree != binding.tree {
            "the receipt is for another tree"
        } else if receipt.branch != binding.branch {
            "the receipt is for another branch"
        } else if !names_repository(&receipt.repository, binding) {
            "the receipt is for another repository"
        } else if !receipt.approved {
            "the receipt does not approve the change"
        } else if receipt.author_id != receipt.worker_id || receipt.author_id == receipt.reviewer_id {
            "the receipt does not separate the author from the verifier"
        } else if identities.iter().any(|value| value.trim().is_empty()) || receipt.generation == 0 {
            "the receipt has a blank identity"
        } else if receipt.passed == 0
            || receipt.failed != 0
            || receipt.ignored != 0
            || !required_tests_valid(receipt.required_tests.as_deref(), receipt.passed)
        {
            "the receipt does not show a clean test run"
        } else if !is_commit(&receipt.base) {
            "the receipt names no base commit"
        } else {
            return Ok(receipt.base);
        };
        Err(refusal.to_owned())
    }

    fn read(&self, tree: &str, extension: &str, valid: impl Fn(u64) -> bool) -> Result<Vec<u8>, String> {
        let path = self.root.join(format!("{tree}.{extension}"));
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("the signed receipt {} is unavailable: {error}", path.display()))?;
        if !metadata.is_file() || !valid(metadata.len()) {
            return Err(format!("the signed receipt {} is not a valid file", path.display()));
        }
        fs::read(&path).map_err(|error| format!("the signed receipt {} is unreadable: {error}", path.display()))
    }
}

fn absolute_env(name: &str) -> Result<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .with_context(|| format!("a publication target sets requireSignedReceipt, so {name} must be an absolute path"))?
        .canonicalize()
        .with_context(|| format!("resolve {name}"))
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

/// Receipts carry the remote URL the branch was published to, while a target is
/// `owner/repository`. Accept the merge remote itself or a github.com URL.
fn names_repository(repository: &str, binding: &Binding<'_>) -> bool {
    repository == binding.origin
        || ["https://github.com/", "ssh://git@github.com/", "git@github.com:"]
            .iter()
            .filter_map(|prefix| repository.strip_prefix(prefix))
            .any(|name| name.strip_suffix(".git").unwrap_or(name) == binding.target)
}

fn is_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn required_tests_valid(required: Option<&[String]>, passed: u64) -> bool {
    let Some(tests) = required else {
        return true;
    };
    let distinct: std::collections::HashSet<_> = tests.iter().collect();
    !tests.is_empty()
        && tests.len() <= MAX_REQUIRED_TESTS
        && u64::try_from(tests.len()).is_ok_and(|count| count <= passed)
        && distinct.len() == tests.len()
        && tests.iter().all(|name| !name.trim().is_empty())
}
