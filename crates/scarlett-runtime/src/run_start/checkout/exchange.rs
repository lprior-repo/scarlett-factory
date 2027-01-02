//! Request and answer files shared by the server and the independent verifier.
//!
//! The server asks; `dev verify serve` answers. Nothing in this directory
//! grants publication: `Checkout::require_receipt` still checks the signature.
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::future::Future;
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Checkout, artifact_resource, candidate, paths_overlap, publication, validate_revision,
};
use crate::artifacts::access::{ArtifactAccessScope, AuthorizedAccess, TrustedCallerScope};
use crate::artifacts::rejection::RejectionCode;
use crate::sandbox::Toolchain;

const REQUESTS_ENV: &str = "SCARLETT_VERIFICATION_REQUESTS";
pub(super) const POLICY_ENV: &str = "SCARLETT_VERIFIER_POLICY";
const WAIT_ENV: &str = "SCARLETT_VERIFICATION_WAIT_SECONDS";
const DEFAULT_WAIT_SECONDS: u64 = 300;
/// Below the ten-minute controller turn limit, so a slow verifier produces its
/// own error instead of an unexplained turn timeout.
pub const MAX_WAIT_SECONDS: u64 = 540;
const POLL: Duration = Duration::from_secs(1);
/// Kept free after the wait for the remote probe and the push.
const PUBLISH_RESERVE: Duration = Duration::from_secs(30);
const MAX_MESSAGE_BYTES: u64 = 16 * 1024;
const MAX_POLICY_BYTES: u64 = 256 * 1024;
const MAX_DETAIL_CHARS: usize = 600;
const MAX_HOLDOUTS: usize = 16;
const MAX_HOLDOUT_BYTES: u64 = 256 * 1024;
const REQUEST_SUFFIX: &str = ".request.json";
const ANSWER_SUFFIX: &str = ".answer.json";
const PENDING_PREFIX: &str = ".pending-";

/// One candidate the server wants verified. Every field is a claim: the
/// verifier resolves sources, packages and required tests from its own policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationRequest {
    pub request_id: String,
    pub tree: String,
    pub base: String,
    pub package: String,
    pub passed: u64,
    pub artifact_id: String,
    #[serde(default)]
    pub contract_test: Option<String>,
    pub task_id: String,
    pub generation: u64,
    pub worker_id: String,
    pub repository: String,
    pub branch: String,
    /// Unix seconds after which the server no longer waits.
    pub expires: i64,
}

impl VerificationRequest {
    pub fn validate(&self, now: i64) -> Result<(), RejectionCode> {
        let printable = |value: &str, max: usize| {
            !value.trim().is_empty()
                && value.len() <= max
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        };
        let digest = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        if !is_request_id(&self.request_id)
            || validate_revision(&self.tree).is_err()
            || validate_revision(&self.base).is_err()
            || !digest(&self.artifact_id)
            || self.contract_test.as_deref().is_some_and(|value| !digest(value))
            || !printable(&self.package, 64)
            || self.passed == 0
            || Uuid::parse_str(&self.task_id).is_err()
            || self.generation == 0
            || i64::try_from(self.generation).is_err()
            || !printable(&self.worker_id, 256)
            || !printable(&self.repository, 2048)
            || self.branch.len() > 200
            || !publication::is_candidate_target(&format!("refs/heads/{}", self.branch))
        {
            return Err(RejectionCode::InvalidManifest);
        }
        let latest = now.saturating_add(match i64::try_from(MAX_WAIT_SECONDS) {
            Ok(seconds) => seconds + 60,
            Err(_) => 60,
        });
        if self.expires <= now || self.expires > latest {
            return Err(RejectionCode::Expiry);
        }
        Ok(())
    }
}

/// The verifier's reply. `Issued` only ends the wait; it carries no authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum VerificationAnswer {
    Issued,
    Rejected { code: RejectionCode, detail: String },
}

fn is_request_id(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| id.simple().to_string() == value)
}

/// Returns the request ID when `name` is a request file name.
pub fn request_id(name: &str) -> Option<&str> {
    name.strip_suffix(REQUEST_SUFFIX)
        .filter(|id| is_request_id(id))
}

pub fn is_request_name(name: &str) -> bool {
    name.ends_with(REQUEST_SUFFIX)
}

/// Whether `name` is an answer or an interrupted write that nobody may collect.
pub fn is_leftover_name(name: &str) -> bool {
    name.ends_with(ANSWER_SUFFIX) || name.starts_with(PENDING_PREFIX)
}

/// Resolves an operator directory that other accounts cannot enter.
pub fn private_directory(path: &Path, name: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("{name} must be an absolute directory"));
    }
    let root = path
        .canonicalize()
        .map_err(|_| format!("{name} directory is unavailable"))?;
    let metadata = fs::metadata(&root).map_err(|_| format!("{name} directory is unavailable"))?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o007 != 0 {
        return Err(format!(
            "{name} must be a directory closed to other accounts"
        ));
    }
    Ok(root)
}

/// Reads a bounded regular file without following a link or blocking on a pipe.
fn read_regular(path: &Path, limit: u64) -> io::Result<(Vec<u8>, fs::Metadata)> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let flags = i32::try_from(flags.bits())
        .map_err(|_| io::Error::new(io::ErrorKind::Unsupported, "unsupported open flags"))?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)?;
    let metadata = file.metadata()?;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a bounded regular file",
        )
    };
    if !metadata.is_file() || metadata.len() > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |length| length > limit) {
        return Err(invalid());
    }
    Ok((bytes, metadata))
}

fn write_atomic(root: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    // The umask decides whether a shared group may read the file.
    let mut file = tempfile::Builder::new()
        .prefix(PENDING_PREFIX)
        .permissions(fs::Permissions::from_mode(0o640))
        .tempfile_in(root)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(root.join(name)).map_err(|error| error.error)?;
    fs::File::open(root)?.sync_all()
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Reads and validates one request file named by the verifier's own scan.
pub fn read_request(root: &Path, id: &str, now: i64) -> Result<VerificationRequest, RejectionCode> {
    let (bytes, _) = read_regular(
        &root.join(format!("{id}{REQUEST_SUFFIX}")),
        MAX_MESSAGE_BYTES,
    )
    .map_err(|_| RejectionCode::InvalidManifest)?;
    let request: VerificationRequest =
        serde_json::from_slice(&bytes).map_err(|_| RejectionCode::InvalidManifest)?;
    if request.request_id != id {
        return Err(RejectionCode::InvalidManifest);
    }
    request.validate(now)?;
    Ok(request)
}

pub fn request_pending(root: &Path, id: &str) -> bool {
    fs::symlink_metadata(root.join(format!("{id}{REQUEST_SUFFIX}"))).is_ok()
}

pub fn write_request(root: &Path, request: &VerificationRequest) -> io::Result<()> {
    write_atomic(
        root,
        &format!("{}{REQUEST_SUFFIX}", request.request_id),
        request,
    )
}

/// Publishes the answer first and then retires the request, so an interrupted
/// verifier repeats the work instead of losing it.
pub fn finish_request(root: &Path, id: &str, answer: &VerificationAnswer) -> io::Result<()> {
    let answer_path = root.join(format!("{id}{ANSWER_SUFFIX}"));
    if request_pending(root, id) {
        write_atomic(root, &format!("{id}{ANSWER_SUFFIX}"), answer)?;
    }
    match fs::remove_file(root.join(format!("{id}{REQUEST_SUFFIX}"))) {
        // The server withdrew the request, so nobody will collect the answer.
        Err(error) if error.kind() == io::ErrorKind::NotFound => remove_if_present(&answer_path),
        result => result,
    }
}

pub fn read_answer(root: &Path, id: &str) -> io::Result<Option<VerificationAnswer>> {
    match read_regular(
        &root.join(format!("{id}{ANSWER_SUFFIX}")),
        MAX_MESSAGE_BYTES,
    ) {
        Ok((bytes, _)) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Withdraws the request on every exit, including a dropped turn.
struct Submission {
    root: PathBuf,
    id: String,
}

impl Drop for Submission {
    fn drop(&mut self) {
        for suffix in [REQUEST_SUFFIX, ANSWER_SUFFIX] {
            let _ = remove_if_present(&self.root.join(format!("{}{suffix}", self.id)));
        }
    }
}

fn wait_limit(configured: Option<&str>) -> Result<u64, String> {
    let Some(value) = configured else {
        return Ok(DEFAULT_WAIT_SECONDS);
    };
    match value.parse() {
        Ok(seconds) if (1..=MAX_WAIT_SECONDS).contains(&seconds) => Ok(seconds),
        _ => Err(format!(
            "{WAIT_ENV} must be a whole number of seconds from 1 to {MAX_WAIT_SECONDS}"
        )),
    }
}

async fn bind_verification_lease(
    checkout: &Checkout,
    request: &VerificationRequest,
) -> Result<(), VerificationFailure> {
    let lease = checkout.publication_lease.as_ref()
        .ok_or("Automated publication requires a durable worker lease")?;
    let generation = i64::try_from(request.generation)
        .map_err(|_| "Invalid verification lease generation")?;
    let bound: Option<bool> = sqlx::query_scalar(
        "UPDATE factory_pending_starts SET verification_repository=$4, verification_base=$5
         WHERE id=$1::uuid AND claim_generation=$2 AND lease_owner=$3
           AND status='leased' AND lease_expires_at>clock_timestamp()
           AND org_id=$6 AND factory_project_id=$7
           AND (observed_parent IS NULL OR observed_parent=$5) RETURNING true"
    ).bind(&request.task_id).bind(generation).bind(&request.worker_id)
        .bind(&request.repository).bind(&request.base).bind(&checkout.mapping.org_id)
        .bind(&checkout.mapping.factory_project_id).fetch_optional(&lease.pool)
        .await.map_err(|_| "Could not bind the verification request lease")?;
    bound.ok_or("The verification request lease is no longer active")?;
    Ok(())
}

fn verification_request(
    checkout: &Checkout,
    tree: &str,
    branch: &str,
    package: &str,
    passed: u64,
    seconds: u64,
) -> Result<VerificationRequest, String> {
    let lease = checkout
        .publication_lease
        .as_ref()
        .ok_or("Automated publication requires a durable worker lease")?;
    let now = chrono::Utc::now().timestamp();
    let request = VerificationRequest {
        request_id: Uuid::new_v4().simple().to_string(),
        tree: tree.to_owned(),
        base: checkout.mapping.revision.clone(),
        package: package.to_owned(),
        passed,
        artifact_id: checkout
            .applied_artifact
            .clone()
            .ok_or("Applied patch artifact is unavailable")?,
        contract_test: None,
        task_id: lease.task_id.clone(),
        generation: lease.generation,
        worker_id: lease.worker_id.clone(),
        repository: checkout
            .remote_url()
            .ok_or("Missing configured repository URL")?
            .to_owned(),
        branch: branch.to_owned(),
        expires: now.saturating_add(match i64::try_from(seconds) {
            Ok(seconds) => seconds,
            Err(_) => 0,
        }),
    };
    request
        .validate(now)
        .map_err(|_| "This candidate cannot be described to the independent verifier")?;
    Ok(request)
}

fn wait_expired(seconds: u64, limit: u64) -> String {
    let advice = if seconds < limit {
        "This turn has no time left to wait longer".to_owned()
    } else {
        format!("Check that scarlett-native-verifier.service is running, or raise {WAIT_ENV}")
    };
    format!("No answer from the independent verifier within {seconds} seconds. {advice}")
}

mod near_miss;
#[cfg(test)]
#[path = "exchange/near_miss_tests.rs"]
mod near_miss_tests;

#[derive(Debug, thiserror::Error)]
pub enum VerificationFailure {
    #[error("holdout_failed: The independent verifier rejected this candidate: {0}")]
    Holdout(String),
    #[error("{0}")]
    Other(String),
}

impl From<String> for VerificationFailure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for VerificationFailure {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

fn rejected_answer(code: RejectionCode, detail: &str) -> VerificationFailure {
    let detail: String = detail
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_DETAIL_CHARS)
        .collect();
    let action = match code.controller_action() {
        Some(scarlett_core::controller_action::ControllerAction::RepairClause) => " Controller action: repair_clause.",
        _ => "",
    };
    format!(
        "{}: {}. The independent verifier rejected this candidate: {detail}{action}",
        code.as_str(),
        code.safe_message()
    )
    .into()
}

fn verification_wait(
    checkout: &Checkout,
    requests: &OsStr,
    turn_ends: tokio::time::Instant,
) -> Result<(u64, u64, PathBuf), String> {
    let configured_wait = match std::env::var(WAIT_ENV) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => Some(String::new()),
    };
    let limit = wait_limit(configured_wait.as_deref())?;
    let remaining = turn_ends
        .saturating_duration_since(tokio::time::Instant::now())
        .saturating_sub(PUBLISH_RESERVE)
        .as_secs();
    if remaining == 0 {
        return Err("Too little time is left in this turn for independent verification".into());
    }
    let root = private_directory(Path::new(requests), REQUESTS_ENV)?;
    let receipts = checkout.receipt_directory()?;
    if paths_overlap(&root, &checkout.roots.worktree)
        || paths_overlap(&root, checkout.workspace.path())
        || paths_overlap(&root, &checkout.roots.temp)
        || paths_overlap(&root, &receipts)
    {
        return Err(
            "Verification requests must live outside checkout, temporary roots, and receipts"
                .into(),
        );
    }
    checkout.verifier_public_key(&receipts)?;
    checkout
        .toolchain_version()
        .ok_or("Missing SCARLETT_VERIFIED_TOOLCHAIN policy")?;
    Ok((limit, limit.min(remaining), root))
}

impl Checkout {
    /// Asks the independent verifier for a receipt and waits for its answer.
    ///
    /// Does nothing when no request directory is configured. Success means only
    /// that waiting is over: the caller must still pass `require_receipt`.
    /// `active` is polled so a cancelled turn or a lost lease ends the wait,
    /// and the wait always ends before `turn_ends`.
    pub async fn await_independent_receipt<F, Fut>(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
        turn_ends: tokio::time::Instant,
        mut active: F,
    ) -> Result<(), VerificationFailure>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
    {
        // An empty value lets an operator switch off the unit file's default.
        let Some(requests) = std::env::var_os(REQUESTS_ENV).filter(|value| !value.is_empty())
        else {
            return Ok(());
        };
        let (limit, seconds, root) = verification_wait(self, &requests, turn_ends)?;
        let mut request = verification_request(self, tree, branch, package, passed, seconds)?;
        bind_verification_lease(self, &request).await?;
        if let Some(lease) = &self.publication_lease {
            if let Some(contract) = crate::pg::clause_contracts::task_contract(
                &lease.pool, &self.mapping.org_id, &self.mapping.factory_project_id,
                &lease.task_id, lease.generation,
            ).await.map_err(|error| error.to_string())? {
                let source = contract.draft["acceptance_test"].as_str()
                    .ok_or("Locked acceptance test is missing")?;
                let store = self.artifact_store.as_ref().ok_or("Approved contract requires an artifact store")?;
                request.contract_test = Some(store.put_scoped(&self.artifact_access, source.as_bytes()).map_err(|_| "Could not store the approved contract test")?);
            }
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        let mut submission = None;
        for _ in 0..=seconds {
            if request.contract_test.is_none() && matches!(
                self.inspect_receipt(tree, branch, package, passed),
                Ok(Ok(()))
            ) {
                return Ok(());
            }
            if submission.is_none() {
                submission = Some(Submission {
                    root: root.clone(),
                    id: request.request_id.clone(),
                });
                write_request(&root, &request)
                    .map_err(|_| "Could not submit the independent verification request")?;
            }
            match read_answer(&root, &request.request_id) {
                Ok(None) => {}
                Ok(Some(VerificationAnswer::Issued)) => return Ok(()),
                Ok(Some(VerificationAnswer::Rejected {
                    code: RejectionCode::HoldoutFailed,
                    detail,
                })) => {
                    near_miss::record(self, &request, &detail, deadline).await?;
                    return Err(VerificationFailure::Holdout(detail));
                }
                Ok(Some(VerificationAnswer::Rejected { code, detail })) => {
                    near_miss::record_diagnostic(self, &request, code, &detail, deadline).await?;
                    return Err(rejected_answer(code, code.safe_message()));
                }
                Err(_) => {
                    return Err("The independent verifier returned an unreadable answer".into());
                }
            }
            if !active().await {
                return Err(
                    "Independent verification stopped because this run is no longer active".into(),
                );
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(wait_expired(seconds, limit).into());
            }
            tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + POLL)).await;
        }
        Err(wait_expired(seconds, limit).into())
    }
}

/// What the verifier's operator allows it to approve.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierPolicy {
    repositories: Vec<VerifiedRepository>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedRepository {
    org_id: String,
    factory_project_id: String,
    #[serde(default)]
    project_repository_id: Option<String>,
    repository: String,
    mirror_path: PathBuf,
    trusted_ref: String,
    #[serde(default)]
    toolchain: Option<Toolchain>,
    #[serde(default)]
    moon_ci: Option<PathBuf>,
    packages: Vec<VerifiedPackage>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedPackage {
    pub name: String,
    pub required_tests: Vec<String>,
    /// Must be set to accept a package without required tests. Any passing
    /// test then counts, including one the candidate wrote.
    #[serde(default)]
    allow_no_required_tests: bool,
    /// Paths a candidate may change, from the repository root. Without it:
    /// the `*.rs` files in this package's `src`.
    #[serde(default)]
    editable: Option<Vec<String>>,
    /// Tests the agent never sees. A failure tells it only the clause.
    #[serde(default)]
    holdouts: Vec<HoldoutFile>,
    #[serde(default)]
    replay: Vec<HoldoutFile>,
    #[serde(default)]
    pub(crate) rust_gate: crate::cli::verify::gate_policy::Policy,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HoldoutFile {
    clause: String,
    file: PathBuf,
    #[serde(default)]
    replacements: Vec<PathBuf>,
}

/// One hidden integration test file and the requirement it checks.
pub struct Holdout {
    pub clause: String,
    pub source: Vec<u8>,
}

fn read_case(clause: &str, file: &Path) -> Result<Holdout, String> {
    let (source, metadata) = read_regular(file, MAX_HOLDOUT_BYTES)
        .map_err(|_| format!("holdout test {clause} is unavailable"))?;
    if metadata.permissions().mode() & 0o077 != 0 || source.is_empty() {
        return Err(format!("holdout test {clause} must be private to the verifier account"));
    }
    Ok(Holdout { clause: clause.to_owned(), source })
}

impl VerifiedPackage {
    pub fn holdout_files(&self) -> impl Iterator<Item = &Path> {
        self.holdouts.iter().chain(&self.replay).flat_map(|case| {
            std::iter::once(case.file.as_path()).chain(case.replacements.iter().map(PathBuf::as_path))
        })
    }

    /// Only the verifier may call this: the server must not hold the contents.
    pub fn read_holdouts(&self) -> Result<Vec<Holdout>, String> {
        self.holdouts
            .iter()
            .chain(&self.replay)
            .map(|case| read_case(&case.clause, &case.file))
            .collect()
    }

    pub(crate) fn rotated_cases(&self, promoted: &[Holdout]) -> Result<Vec<Holdout>, String> {
        let mut cases = Vec::new();
        for case in self.holdouts.iter().chain(&self.replay) {
            let mut selected = None;
            for file in std::iter::once(&case.file).chain(&case.replacements) {
                let item = read_case(&case.clause, file)?;
                if !promoted.iter().any(|old| old.source == item.source) {
                    selected = Some(item);
                    break;
                }
            }
            cases.push(selected.ok_or_else(|| format!("a new private case is required for clause {}", case.clause))?);
        }
        Ok(cases)
    }

    pub(crate) fn can_promote(&self, clause: &str) -> bool {
        self.holdouts.iter().any(|case| case.clause == clause)
    }

    fn validate_holdouts(&self) -> Result<(), String> {
        let mut clauses = BTreeSet::new();
        let valid = self.holdouts.len().saturating_add(self.replay.len()) <= MAX_HOLDOUTS
            && self.holdouts.iter().chain(&self.replay).all(|case| {
                near_miss::valid_clause(&case.clause) && case.file.is_absolute() && clauses.insert(&case.clause)
                    && case.replacements.len() <= 8 && case.replacements.iter().all(|file| file.is_absolute())
            });
        valid.then_some(()).ok_or_else(|| {
            format!(
                "verifier policy, package {:?}: holdouts needs at most {MAX_HOLDOUTS} entries, each with its own clause id (letters, digits, '-', '_', '.') and an absolute file",
                self.name
            )
        })
    }

    /// Empty means the default.
    pub fn editable(&self) -> &[String] {
        match self.editable.as_deref() {
            Some(editable) => editable,
            None => &[],
        }
    }
}

impl VerifierPolicy {
    /// Loads the operator file. Refuses one that another account could edit.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("verifier policy path must be absolute".into());
        }
        let (bytes, metadata) = read_regular(path, MAX_POLICY_BYTES)
            .map_err(|error| format!("verifier policy is unavailable: {error}"))?;
        if metadata.permissions().mode() & 0o022 != 0 {
            return Err("verifier policy must not be writable by group or others".into());
        }
        let policy: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("verifier policy is invalid: {error}"))?;
        if policy.repositories.is_empty() {
            return Err("verifier policy names no repository".into());
        }
        let mut urls = BTreeSet::new();
        for repository in &policy.repositories {
            let mut packages = BTreeSet::new();
            if !urls.insert(&repository.repository) {
                return Err("verifier policy lists a repository URL twice".into());
            }
            if !repository.mirror_path.is_absolute() {
                return Err("verifier mirror_path must be absolute".into());
            }
            if !repository
                .trusted_ref
                .strip_prefix("refs/heads/")
                .is_some_and(|name| !name.is_empty() && !name.starts_with("scarlett/"))
            {
                return Err("verifier trusted_ref must be a refs/heads/ branch outside the scarlett/ candidate namespace".into());
            }
            if repository.moon_ci.as_ref().is_some_and(|executable| !executable.is_absolute()) {
                return Err("verifier moon_ci executable must be an absolute path".into());
            }
            if repository.packages.is_empty()
                || !repository
                    .packages
                    .iter()
                    .all(|package| !package.name.is_empty() && packages.insert(&package.name))
            {
                return Err(
                    "verifier policy needs unique package names for each repository".into(),
                );
            }
            if let Some(package) = repository.packages.iter().find(|package| {
                package.required_tests.is_empty() && !package.allow_no_required_tests
            }) {
                return Err(format!(
                    "verifier policy names no required_tests for package {:?}; list them, or set allow_no_required_tests to true",
                    package.name
                ));
            }
            for package in &repository.packages {
                package.validate_holdouts()?;
                package.rust_gate.validate()?;
                if let Some(editable) = &package.editable {
                    candidate::validate_patterns(editable).map_err(|error| {
                        format!("verifier policy, package {:?}: {error}", package.name)
                    })?;
                }
            }
            repository.artifact_scope()?;
        }
        Ok(policy)
    }

    pub fn repositories(&self) -> &[VerifiedRepository] {
        &self.repositories
    }

    pub fn repository(&self, url: &str) -> Option<&VerifiedRepository> {
        self.repositories
            .iter()
            .find(|repository| repository.repository == url)
    }
}

impl VerifiedRepository {
    pub(crate) fn project_scope(&self) -> (&str, &str) {
        (&self.org_id, &self.factory_project_id)
    }

    pub fn mirror_path(&self) -> &Path {
        &self.mirror_path
    }

    pub fn toolchain(&self) -> Option<&Toolchain> {
        self.toolchain.as_ref()
    }

    pub(crate) fn moon_ci(&self) -> Option<&Path> {
        self.moon_ci.as_deref()
    }

    pub fn trusted_ref(&self) -> &str {
        &self.trusted_ref
    }

    pub fn packages(&self) -> &[VerifiedPackage] {
        &self.packages
    }

    pub fn package(&self, name: &str) -> Option<&VerifiedPackage> {
        self.packages.iter().find(|package| package.name == name)
    }

    fn artifact_scope(&self) -> Result<ArtifactAccessScope, String> {
        ArtifactAccessScope::new(
            self.org_id.clone(),
            artifact_resource(
                &self.factory_project_id,
                self.project_repository_id.as_deref(),
            ),
        )
        .map_err(|_| "verifier policy has an invalid project scope".to_owned())
    }

    /// Reads only artifacts stored for the project the operator named here.
    pub fn artifact_access(&self) -> Result<AuthorizedAccess, String> {
        let scope = self.artifact_scope()?;
        AuthorizedAccess::authorize(
            &TrustedCallerScope::from_operator_scope(scope.clone()),
            &scope,
        )
        .map_err(|_| "verifier artifact access could not be authorized".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_promoted_case_cannot_be_reused_as_private_evidence() -> TestResult {
        let dir = tempfile::tempdir()?;
        let original = dir.path().join("original.rs");
        let next = dir.path().join("next.rs");
        for (file, source) in [(&original,"old"), (&next,"new")] {
            fs::write(file,source)?;
            fs::set_permissions(file,fs::Permissions::from_mode(0o600))?;
        }
        let package: VerifiedPackage = serde_json::from_value(serde_json::json!({
            "name":"fixture","required_tests":["public"],
            "holdouts":[{"clause":"round-trip","file":original,"replacements":[next]}]
        }))?;
        let mut promoted = package.read_holdouts()?;
        let rotated = package.rotated_cases(&promoted)?;
        assert_eq!(rotated.first().map(|item| item.source.as_slice()),Some(b"new".as_slice()));
        promoted.extend(rotated);
        assert!(package.rotated_cases(&promoted).is_err());
        Ok(())
    }

    fn request() -> VerificationRequest {
        VerificationRequest {
            request_id: Uuid::new_v4().simple().to_string(),
            tree: "a".repeat(40),
            base: "b".repeat(40),
            package: "fixture".into(),
            passed: 1,
            artifact_id: "c".repeat(64),
            contract_test: None,
            task_id: Uuid::new_v4().to_string(),
            generation: 1,
            worker_id: "worker:1".into(),
            repository: "https://example.com/repo.git".into(),
            branch: "scarlett/topic".into(),
            expires: 1_100,
        }
    }

    #[test]
    fn failed_required_clause_reports_repair_action() {
        let failure = rejected_answer(RejectionCode::RequiredTestFailed, "contract check failed");
        assert!(failure.to_string().contains("repair_clause"));
        let failure = rejected_answer(RejectionCode::InvalidSignature, "invalid receipt");
        assert!(!failure.to_string().contains("repair_clause"));
    }

    #[test]
    fn wait_is_bounded_and_malformed_values_are_errors() {
        assert_eq!(wait_limit(None), Ok(DEFAULT_WAIT_SECONDS));
        assert_eq!(wait_limit(Some("540")), Ok(540));
        for value in ["", "0", "541", "-1", "5m", "1.5"] {
            assert!(wait_limit(Some(value)).is_err(), "{value}");
        }
    }

    #[test]
    fn request_claims_are_bounded() {
        assert_eq!(request().validate(1_000), Ok(()));
        let invalid: [fn(&mut VerificationRequest); 8] = [
            |r| r.request_id = "../escape".into(),
            |r| r.tree = "main".into(),
            |r| r.base = "--upload-pack=x".into(),
            |r| r.artifact_id = "../../secret".into(),
            |r| r.branch = "main".into(),
            |r| r.worker_id = "a\nb".into(),
            |r| r.passed = 0,
            |r| r.generation = 0,
        ];
        for change in invalid {
            let mut request = request();
            change(&mut request);
            assert_eq!(request.validate(1_000), Err(RejectionCode::InvalidManifest));
        }
        for expires in [1_000, 10_000] {
            let mut request = request();
            request.expires = expires;
            assert_eq!(request.validate(1_000), Err(RejectionCode::Expiry));
        }
    }

    #[test]
    fn requests_and_answers_round_trip_and_leave_nothing_behind() -> TestResult {
        let root = tempfile::tempdir()?;
        let request = request();
        write_request(root.path(), &request)?;
        assert_eq!(
            read_request(root.path(), &request.request_id, 1_000),
            Ok(request.clone())
        );
        let answer = VerificationAnswer::Rejected {
            code: RejectionCode::Tree,
            detail: "tree".into(),
        };
        finish_request(root.path(), &request.request_id, &answer)?;
        assert!(!request_pending(root.path(), &request.request_id));
        assert_eq!(read_answer(root.path(), &request.request_id)?, Some(answer));
        drop(Submission {
            root: root.path().to_owned(),
            id: request.request_id.clone(),
        });
        // A withdrawn request must not gain an answer that nobody collects.
        finish_request(
            root.path(),
            &request.request_id,
            &VerificationAnswer::Issued,
        )?;
        assert_eq!(fs::read_dir(root.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn links_oversized_files_and_foreign_ids_are_not_read() -> TestResult {
        let root = tempfile::tempdir()?;
        let request = request();
        let path = |id: &str| root.path().join(format!("{id}{REQUEST_SUFFIX}"));
        let other = Uuid::new_v4().simple().to_string();
        fs::write(path(&other), serde_json::to_vec(&request)?)?;
        assert_eq!(
            read_request(root.path(), &other, 1_000),
            Err(RejectionCode::InvalidManifest)
        );
        let linked = Uuid::new_v4().simple().to_string();
        std::os::unix::fs::symlink(path(&other), path(&linked))?;
        assert_eq!(
            read_request(root.path(), &linked, 1_000),
            Err(RejectionCode::InvalidManifest)
        );
        let large = Uuid::new_v4().simple().to_string();
        fs::write(path(&large), vec![b' '; 17 * 1024])?;
        assert_eq!(
            read_request(root.path(), &large, 1_000),
            Err(RejectionCode::InvalidManifest)
        );
        Ok(())
    }

    #[test]
    fn policy_refuses_shared_write_access_and_ambiguous_entries() -> TestResult {
        let root = tempfile::tempdir()?;
        let path = root.path().join("policy.json");
        let entry = serde_json::json!({
            "org_id": "local", "factory_project_id": "project",
            "repository": "https://example.com/repo.git", "mirror_path": "/srv/repo.git",
            "trusted_ref": "refs/heads/main",
            "packages": [{"name": "fixture", "required_tests": ["adds"]}]
        });
        let load = |value: serde_json::Value, mode| {
            fs::write(&path, value.to_string())?;
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
            Ok::<_, io::Error>(VerifierPolicy::load(&path))
        };
        assert!(load(serde_json::json!({"repositories": [entry]}), 0o600)?.is_ok());
        assert!(load(serde_json::json!({"repositories": [entry]}), 0o620)?.is_err());
        assert!(load(serde_json::json!({"repositories": [entry, entry]}), 0o600)?.is_err());
        assert!(load(serde_json::json!({"repositories": []}), 0o600)?.is_err());
        for (key, value) in [
            (
                "trusted_ref",
                serde_json::json!("refs/heads/scarlett/topic"),
            ),
            ("trusted_ref", serde_json::json!("main")),
            ("mirror_path", serde_json::json!("repo.git")),
            ("packages", serde_json::json!([])),
            (
                "packages",
                serde_json::json!([{"name": "fixture", "required_tests": []}]),
            ),
            (
                "packages",
                serde_json::json!([{"name": "fixture", "required_tests": [], "allow_no_required_tests": false}]),
            ),
            ("extra", serde_json::json!(true)),
        ] {
            let mut changed = entry.clone();
            changed[key] = value;
            assert!(
                load(serde_json::json!({"repositories": [changed]}), 0o600)?.is_err(),
                "{key}"
            );
        }
        for (editable, valid) in [
            (serde_json::json!(["src/**/*.rs", "util/src/**"]), true),
            (serde_json::json!([]), false),
            (serde_json::json!(["../src/**"]), false),
            (serde_json::json!("src/**"), false),
        ] {
            let mut changed = entry.clone();
            changed["packages"][0]["editable"] = editable;
            assert_eq!(
                load(serde_json::json!({"repositories": [changed]}), 0o600)?.is_ok(),
                valid
            );
        }
        let mut opted_out = entry.clone();
        opted_out["packages"] = serde_json::json!([
            {"name": "fixture", "required_tests": [], "allow_no_required_tests": true}
        ]);
        assert!(load(serde_json::json!({"repositories": [opted_out]}), 0o600)?.is_ok());
        Ok(())
    }
}
