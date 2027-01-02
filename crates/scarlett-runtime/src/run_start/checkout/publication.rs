use std::future::Future;
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command as AsyncCommand;

use crate::pg::factory_attempt_archive::MovedParentBoundary;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy)]
pub(super) struct ReceiptBinding<'a> {
    pub task_id: &'a str,
    pub generation: u64,
    pub worker_id: &'a str,
    pub tree: &'a str,
    pub base: &'a str,
    pub branch: &'a str,
    pub repository: &'a str,
    pub package: &'a str,
    pub passed: u64,
    pub toolchain: &'a str,
    pub artifact_id: &'a str,
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    pub now: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReceipt {
    policy: Option<String>,
    task_id: Option<String>,
    generation: Option<u64>,
    worker_id: Option<String>,
    author_id: Option<String>,
    reviewer_id: Option<String>,
    tree: Option<String>,
    base: Option<String>,
    branch: Option<String>,
    repository: Option<String>,
    package: Option<String>,
    passed: Option<u64>,
    failed: Option<u64>,
    ignored: Option<u64>,
    approved: Option<bool>,
    formatted: Option<bool>,
    toolchain: Option<String>,
    expires: Option<i64>,
    artifact_id: Option<String>,
    #[serde(default)]
    required_tests: Option<Vec<String>>,
    #[serde(default, rename = "clause_evidence")]
    _clause_evidence: Option<std::collections::BTreeMap<String, scarlett_types::EvidenceLevel>>,
    #[serde(default, rename = "contract_tests")]
    _contract_tests: Option<Vec<serde_json::Value>>,
    #[serde(default, rename = "economy")]
    _economy: Option<crate::pg::clause_contracts::trace::LineCounts>,
}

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
    formatted: bool,
    toolchain: String,
    expires: i64,
    artifact_id: String,
    required_tests: Option<Vec<String>>,
}

impl TryFrom<RawReceipt> for Receipt {
    type Error = ReceiptRejection;

    fn try_from(raw: RawReceipt) -> Result<Self, Self::Error> {
        Ok(Self {
            policy: required_text(raw.policy)?,
            task_id: required_text(raw.task_id)?,
            generation: required(raw.generation)?,
            worker_id: required_text(raw.worker_id)?,
            author_id: required_text(raw.author_id)?,
            reviewer_id: required_text(raw.reviewer_id)?,
            tree: required_text(raw.tree)?,
            base: required_text(raw.base)?,
            branch: required_text(raw.branch)?,
            repository: required_text(raw.repository)?,
            package: required_text(raw.package)?,
            passed: required(raw.passed)?,
            failed: required(raw.failed)?,
            ignored: required(raw.ignored)?,
            approved: required(raw.approved)?,
            formatted: required(raw.formatted)?,
            toolchain: required_text(raw.toolchain)?,
            expires: required(raw.expires)?,
            artifact_id: required_text(raw.artifact_id)?,
            required_tests: raw.required_tests,
        })
    }
}

fn required<T>(value: Option<T>) -> Result<T, ReceiptRejection> {
    value.ok_or(ReceiptRejection::MissingBinding)
}

fn required_text(value: Option<String>) -> Result<String, ReceiptRejection> {
    value
        .filter(|value| !value.trim().is_empty())
        .ok_or(ReceiptRejection::MissingBinding)
}

fn parse_receipt(bytes: &[u8]) -> Result<Receipt, ReceiptRejection> {
    let raw: RawReceipt =
        serde_json::from_slice(bytes).map_err(|_| ReceiptRejection::InvalidReceipt)?;
    raw.try_into()
}

/// Typed internal rejection reasons for a receipt refused before publication.
/// Every variant is classified before any push is attempted so publication can
/// distinguish malformed, incomplete, stale, and mismatched evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReceiptRejection {
    /// The signed bytes could not be parsed as the closed receipt schema.
    InvalidReceipt,
    InvalidSignature,
    /// A mandatory receipt claim was absent or a mandatory identity was blank.
    MissingBinding,
    /// Signed under a policy other than the accepted publication policy.
    Policy,
    /// Signed for a different worktree tree than the one being published.
    Tree,
    /// Signed without approval authority for this publication: wrong worker
    /// or the independent approval bit is unset.
    Authority,
    AuthorMismatch,
    AuthorReviewerConflict,
    /// Validly signed but fenced out by a superseded generation lease.
    Stale,
    /// The expiry is outside the accepted time window.
    Expiry,
    /// The receipt is bound to a different task identity.
    IdentityMismatch,
    /// The verification run did not record a passing formatting check.
    Unformatted,
    /// Signed but some other bound field (base, branch, repository, package,
    /// test evidence, toolchain, artifact) does not match exactly.
    Mismatch,
}

impl ReceiptRejection {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::InvalidReceipt => "invalid_receipt",
            Self::InvalidSignature => "invalid_signature",
            Self::MissingBinding => "missing_binding",
            Self::Policy => "policy",
            Self::Tree => "tree",
            Self::Authority => "authority",
            Self::AuthorMismatch => "author_mismatch",
            Self::AuthorReviewerConflict => "author_reviewer_conflict",
            Self::Stale => "stale",
            Self::Expiry => "expiry",
            Self::IdentityMismatch => "identity_mismatch",
            Self::Unformatted => "formatting_failed",
            Self::Mismatch => "mismatch",
        }
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::InvalidReceipt | Self::MissingBinding => "Invalid receipt JSON",
            Self::InvalidSignature => "Independent receipt signature is invalid",
            Self::Policy => "Verification receipt policy is not scarlett-cargo-v1",
            Self::Tree => "Verification receipt tree does not match the published tree",
            Self::Authority => {
                "Verification receipt worker approval does not authorize this publication"
            }
            Self::AuthorMismatch => {
                "Verification receipt author does not match the candidate worker"
            }
            Self::AuthorReviewerConflict => "Verification receipt author and reviewer must differ",
            Self::Stale => "Verification receipt is fenced by a newer generation",
            Self::Expiry => "Verification receipt is outside the accepted expiry window",
            Self::Unformatted => "Verification receipt does not record a passing formatting check",
            Self::IdentityMismatch | Self::Mismatch => {
                "Verification receipt does not match this publication"
            }
        }
    }
}

pub(super) fn verify_receipt(
    bytes: &[u8],
    binding: ReceiptBinding<'_>,
) -> Result<(), ReceiptRejection> {
    UnparsedPublicKey::new(&ED25519, binding.public_key)
        .verify(bytes, binding.signature)
        .map_err(|_| ReceiptRejection::InvalidSignature)?;
    let receipt = parse_receipt(bytes)?;
    let expires_in_window =
        receipt.expires > binding.now && receipt.expires <= binding.now.saturating_add(3600);
    let matches = receipt.policy == "scarlett-cargo-v1"
        && receipt.task_id == binding.task_id
        && receipt.worker_id == binding.worker_id
        && receipt.author_id == binding.worker_id
        && receipt.author_id != receipt.reviewer_id
        && receipt.reviewer_id == format!("ed25519:{}", blake3::hash(binding.public_key).to_hex())
        && receipt.base == binding.base
        && receipt.branch == binding.branch
        && receipt.repository == binding.repository
        && receipt.package == binding.package
        && receipt.passed == binding.passed
        && receipt.passed > 0
        && receipt.failed == 0
        && receipt.ignored == 0
        && receipt.approved
        && receipt.formatted
        && receipt.toolchain == binding.toolchain
        && receipt.artifact_id == binding.artifact_id
        && required_tests_valid(receipt.required_tests.as_ref(), receipt.passed)
        && expires_in_window;
    if scarlett_core::guards::publish(
        binding.generation,
        receipt.generation,
        matches,
        receipt.tree == binding.tree,
    ) {
        return Ok(());
    }
    Err(receipt_rejection(&receipt, binding, expires_in_window))
}

/// Classifies why a signed receipt failed the publication gate, with a fixed
/// precedence so callers get the most actionable reason first.
fn receipt_rejection(
    receipt: &Receipt,
    binding: ReceiptBinding<'_>,
    expires_in_window: bool,
) -> ReceiptRejection {
    if receipt.policy != "scarlett-cargo-v1" {
        ReceiptRejection::Policy
    } else if receipt.tree != binding.tree {
        ReceiptRejection::Tree
    } else if receipt.worker_id != binding.worker_id || !receipt.approved {
        ReceiptRejection::Authority
    } else if receipt.author_id != binding.worker_id {
        ReceiptRejection::AuthorMismatch
    } else if receipt.author_id == receipt.reviewer_id {
        ReceiptRejection::AuthorReviewerConflict
    } else if binding.generation == 0 || receipt.generation != binding.generation {
        ReceiptRejection::Stale
    } else if !expires_in_window {
        ReceiptRejection::Expiry
    } else if receipt.task_id != binding.task_id {
        ReceiptRejection::IdentityMismatch
    } else if !receipt.formatted {
        ReceiptRejection::Unformatted
    } else {
        ReceiptRejection::Mismatch
    }
}

/// Optional required_tests binding: absent is fine; present must be a bounded,
/// duplicate-free, non-empty list no larger than the passed-test count.
fn required_tests_valid(required: Option<&Vec<String>>, passed: u64) -> bool {
    let Some(tests) = required else {
        return true;
    };
    if tests.is_empty() || tests.len() > 32 {
        return false;
    }
    if !u64::try_from(tests.len()).is_ok_and(|count| count <= passed) {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    tests
        .iter()
        .all(|name| !name.trim().is_empty() && seen.insert(name))
}

#[derive(Debug, PartialEq, Eq)]
pub enum PublishError {
    InactiveBinding,
    NotVerified,
    InvalidRequest(String),
    ProtectedIntegrationRequiresReleaseOwner,
    EffectRecordUnavailable,
    EffectIdentityConflict,
    GitStart(String),
    PushFailed,
    OutputLimitExceeded,
    TargetOccupied,
    MovedParentAtSeal { observed_parent: String },
    MovedParentAtDelivery { observed_parent: String },
    Interrupted,
    RemoteProbeFailed,
    SealStorage,
}

impl From<String> for PublishError {
    fn from(error: String) -> Self {
        Self::GitStart(error)
    }
}

impl From<&str> for PublishError {
    fn from(error: &str) -> Self {
        Self::GitStart(error.to_owned())
    }
}

impl PublishError {
    pub fn moved_parent(&self) -> Option<(&str, MovedParentBoundary)> {
        match self {
            Self::MovedParentAtSeal { observed_parent } => {
                Some((observed_parent, MovedParentBoundary::Seal))
            }
            Self::MovedParentAtDelivery { observed_parent } => {
                Some((observed_parent, MovedParentBoundary::Deliver))
            }
            _ => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::InactiveBinding => "No active writable repository binding".to_owned(),
            Self::NotVerified => "publish requires an applied and verified patch".to_owned(),
            Self::InvalidRequest(error) => error.clone(),
            Self::ProtectedIntegrationRequiresReleaseOwner => "Protected integration requires explicit authorization from a separate trusted release owner; automated workers may publish candidate branches only".to_owned(),
            Self::EffectRecordUnavailable => "Protected publication identity could not be durably recorded".to_owned(),
            Self::EffectIdentityConflict => "Protected publication identity conflicts with its durable record".to_owned(),
            Self::GitStart(error) => format!("Git failed to start: {error}"),
            Self::PushFailed => "Git push failed; publication state could not be confirmed".to_owned(),
            Self::OutputLimitExceeded => "Git command output exceeded the publication limit".to_owned(),
            Self::TargetOccupied => "Git push was rejected because the destination branch already exists; choose a fresh target and re-run independent verification".to_owned(),
            Self::MovedParentAtSeal { .. } => "The repository parent moved before publication; the current attempt must be retired and reverified against the new parent".to_owned(),
            Self::MovedParentAtDelivery { .. } => "The repository parent moved during publication; the current attempt must be retired and reverified against the new parent".to_owned(),
            Self::Interrupted => "Git push interrupted, verify the remote branch before retrying".to_owned(),
            Self::RemoteProbeFailed => "Git push failed and the target branch could not be inspected".to_owned(),
            Self::SealStorage => "Publication storage failed while sealing; retry the publication".to_owned(),
        }
    }
}

pub(super) fn check_remote_parent(
    refs: &str,
    target: &str,
    pinned_parent: &str,
    boundary: MovedParentBoundary,
) -> Result<String, PublishError> {
    let mut head_ref = None;
    let mut head_oid = None;
    let mut target_exists = false;
    for line in refs.lines() {
        let Some((value, name)) = line.split_once('\t') else {
            return Err(PublishError::RemoteProbeFailed);
        };
        if name == "HEAD" {
            if let Some(branch) = value.strip_prefix("ref: refs/heads/") {
                if branch.is_empty() || head_ref.replace(format!("refs/heads/{branch}")).is_some() {
                    return Err(PublishError::RemoteProbeFailed);
                }
            } else {
                super::validate_revision(value).map_err(|_| PublishError::RemoteProbeFailed)?;
                if head_oid.replace(value).is_some() {
                    return Err(PublishError::RemoteProbeFailed);
                }
            }
        } else if name == target {
            target_exists = true;
        }
    }
    let head_ref = head_ref.ok_or(PublishError::RemoteProbeFailed)?;
    let head_oid = head_oid.ok_or(PublishError::RemoteProbeFailed)?;
    classify_parent(head_oid, pinned_parent, boundary)?;
    if target_exists || head_ref == target {
        return Err(PublishError::TargetOccupied);
    }
    Ok(head_oid.to_owned())
}

fn classify_parent(
    observed_parent: &str,
    pinned_parent: &str,
    boundary: super::MovedParentBoundary,
) -> Result<(), PublishError> {
    if observed_parent == pinned_parent {
        return Ok(());
    }
    let observed_parent = observed_parent.to_owned();
    Err(match boundary {
        MovedParentBoundary::Seal => PublishError::MovedParentAtSeal { observed_parent },
        MovedParentBoundary::Deliver => PublishError::MovedParentAtDelivery { observed_parent },
    })
}

const MAX_PUBLICATION_OUTPUT: usize = 64 * 1024;
impl std::fmt::Display for PublishError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for PublishError {}

struct ProcessGroupGuard(Option<i32>);

impl ProcessGroupGuard {
    fn new(child: &tokio::process::Child) -> Self {
        let group = match child.id() {
            Some(pid) => match i32::try_from(pid) {
                Ok(pid) => Some(pid),
                Err(_) => None,
            },
            None => None,
        };
        Self(group)
    }

    fn stop(&mut self) {
        if let Some(raw) = self.0.take()
            && let Some(group) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn stop_process(child: &mut tokio::process::Child, process_group: &mut ProcessGroupGuard) {
    process_group.stop();
    let _ = child.kill().await;
    let _ = child.wait().await;
}

const MAX_SEALED_OBJECTS: usize = 64 * 1024 * 1024;
const PACK_LIMIT: Duration = Duration::from_secs(120);

pub(super) async fn sealed_objects<F, Fut>(
    command: Command,
    commit: &str,
    parent: &str,
    active: &mut F,
) -> Result<Vec<u8>, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !active().await {
        return Err(PublishError::InactiveBinding);
    }
    super::validate_revision(commit).map_err(PublishError::InvalidRequest)?;
    super::validate_revision(parent).map_err(PublishError::InvalidRequest)?;
    let mut command = AsyncCommand::from(command);
    command
        .args(["pack-objects", "--stdout", "--revs"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let input = format!("{commit}\n^{parent}\n");
    let objects = pack(command, input.as_bytes(), MAX_SEALED_OBJECTS, active).await?;
    if objects.is_empty() {
        return Err(PublishError::PushFailed);
    }
    Ok(objects)
}

pub(super) async fn import_objects<F, Fut>(
    command: Command,
    objects: &[u8],
    active: &mut F,
) -> Result<(), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !active().await {
        return Err(PublishError::InactiveBinding);
    }
    if objects.is_empty() || objects.len() > MAX_SEALED_OBJECTS {
        return Err(PublishError::OutputLimitExceeded);
    }
    let mut command = AsyncCommand::from(command);
    command
        .args(["index-pack", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    pack(command, objects, 0, active).await?;
    Ok(())
}

async fn pack<F, Fut>(
    mut command: AsyncCommand,
    input: &[u8],
    limit: usize,
    active: &mut F,
) -> Result<Vec<u8>, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| PublishError::GitStart(error.to_string()))?;
    let mut group = ProcessGroupGuard::new(&child);
    let deadline = tokio::time::sleep(PACK_LIMIT);
    tokio::pin!(deadline);
    macro_rules! stop {
        ($error:expr) => {{
            group.stop();
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err($error);
        }};
    }
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| PublishError::GitStart("stdin".into()))?;
        let mut write = Box::pin(stdin.write_all(input));
        loop {
            tokio::select! {
                result = &mut write => {
                    result.map_err(|_| PublishError::PushFailed)?;
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    if !active().await {
                        stop!(PublishError::Interrupted);
                    }
                }
                _ = &mut deadline => {
                    stop!(PublishError::Interrupted);
                }
            }
        }
    }
    let mut bytes = Vec::new();
    if limit > 0 {
        let stdout = child.stdout.take().ok_or(PublishError::PushFailed)?;
        let mut limited = stdout.take((limit + 1) as u64);
        let mut read = Box::pin(limited.read_to_end(&mut bytes));
        loop {
            tokio::select! {
                result = &mut read => {
                    result.map_err(|_| PublishError::PushFailed)?;
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    if !active().await {
                        stop!(PublishError::Interrupted);
                    }
                }
                _ = &mut deadline => {
                    stop!(PublishError::Interrupted);
                }
            }
        }
        if bytes.len() > limit {
            stop!(PublishError::OutputLimitExceeded);
        }
    }
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                group.disarm();
                break;
            }
            Ok(Some(_)) => {
                group.stop();
                return Err(PublishError::PushFailed);
            }
            Ok(None) => {}
            Err(_) => {
                group.stop();
                return Err(PublishError::PushFailed);
            }
        }
        if !active().await {
            stop!(PublishError::Interrupted);
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            _ = &mut deadline => {
                stop!(PublishError::Interrupted);
            }
        }
    }
    if !active().await {
        return Err(PublishError::Interrupted);
    }
    Ok(bytes)
}

pub(super) async fn run_bounded<F, Fut>(
    command: Command,
    args: &[&str],
    active: &mut F,
) -> Result<String, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut command = AsyncCommand::from(command);
    command.args(args);
    run_async_bounded(&mut command, active).await
}

pub(super) async fn run_bounded_status<F, Fut>(
    command: Command,
    args: &[&str],
    active: &mut F,
) -> Result<(std::process::ExitStatus, String), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut command = AsyncCommand::from(command);
    command.args(args);
    run_async_bounded_status(&mut command, active, true).await
}

async fn read_process_output<F, Fut>(
    child: &mut tokio::process::Child,
    process_group: &mut ProcessGroupGuard,
    stdout: tokio::process::ChildStdout,
    bytes: &mut Vec<u8>,
    mut deadline: std::pin::Pin<&mut tokio::time::Sleep>,
    active: &mut F,
) -> Result<(), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let output_limit = match u64::try_from(MAX_PUBLICATION_OUTPUT + 1) {
        Ok(limit) => limit,
        Err(_) => return Err(PublishError::OutputLimitExceeded),
    };
    let mut limited_stdout = stdout.take(output_limit);
    let mut read = Box::pin(limited_stdout.read_to_end(bytes));
    let mut finished = false;
    for _ in 0..=1200 {
        tokio::select! {
            result = &mut read => {
                result.map_err(|_| PublishError::PushFailed)?;
                finished = true;
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if !active().await {
                    stop_process(child, process_group).await;
                    return Err(PublishError::Interrupted);
                }
            }
            _ = deadline.as_mut() => {
                stop_process(child, process_group).await;
                return Err(PublishError::Interrupted);
            }
        }
    }
    if !finished || bytes.len() > MAX_PUBLICATION_OUTPUT {
        stop_process(child, process_group).await;
        return Err(if finished {
            PublishError::OutputLimitExceeded
        } else {
            PublishError::Interrupted
        });
    }
    Ok(())
}

async fn wait_process_status<F, Fut>(
    child: &mut tokio::process::Child,
    process_group: &mut ProcessGroupGuard,
    mut deadline: std::pin::Pin<&mut tokio::time::Sleep>,
    active: &mut F,
    allow_failure: bool,
) -> Result<std::process::ExitStatus, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..=1200 {
        tokio::select! {
            status = child.wait() => {
                let status = status.map_err(|_| PublishError::PushFailed)?;
                if !allow_failure && !status.success() {
                    return Err(PublishError::PushFailed);
                }
                process_group.disarm();
                return Ok(status);
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if !active().await {
                    stop_process(child, process_group).await;
                    return Err(PublishError::Interrupted);
                }
            }
            _ = deadline.as_mut() => {
                stop_process(child, process_group).await;
                return Err(PublishError::Interrupted);
            }
        }
    }
    stop_process(child, process_group).await;
    Err(PublishError::Interrupted)
}

async fn run_async_bounded<F, Fut>(
    command: &mut AsyncCommand,
    active: &mut F,
) -> Result<String, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let (status, output) = run_async_bounded_status(command, active, false).await?;
    if status.success() {
        Ok(output)
    } else {
        Err(PublishError::PushFailed)
    }
}

async fn run_async_bounded_status<F, Fut>(
    command: &mut AsyncCommand,
    active: &mut F,
    allow_failure: bool,
) -> Result<(std::process::ExitStatus, String), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    command.kill_on_drop(true).process_group(0);
    if !active().await {
        return Err(PublishError::InactiveBinding);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| PublishError::GitStart(error.to_string()))?;
    let mut process_group = ProcessGroupGuard::new(&child);
    let stdout = child.stdout.take().ok_or(PublishError::PushFailed)?;
    let mut bytes = Vec::with_capacity(MAX_PUBLICATION_OUTPUT.min(4096));
    let deadline = tokio::time::sleep(Duration::from_secs(120));
    tokio::pin!(deadline);
    read_process_output(
        &mut child,
        &mut process_group,
        stdout,
        &mut bytes,
        deadline.as_mut(),
        active,
    )
    .await?;
    let status = wait_process_status(
        &mut child,
        &mut process_group,
        deadline.as_mut(),
        active,
        allow_failure,
    )
    .await?;
    let output = String::from_utf8(bytes).map_err(|_| PublishError::PushFailed)?;
    Ok((status, output))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProtectedAuthorization {
    pub policy: String,
    pub repository: String,
    pub target: String,
    pub candidate_branch: String,
    pub task_id: String,
    pub generation: u64,
    pub expected_head: String,
    pub candidate_base: String,
    pub tree: String,
    pub author_id: String,
    pub approver_id: String,
    pub message: String,
    pub expires: i64,
}

pub(super) fn protected_target(branch: &str) -> Option<&str> {
    let target = match branch.strip_prefix("refs/heads/") {
        Some(target) => target,
        None => branch,
    };
    if target.starts_with("refs/") || target.contains([':', '\\', ' ']) {
        return None;
    }
    let protected = matches!(target, "main" | "master" | "develop" | "trunk")
        || target.strip_prefix("release/").is_some_and(|name| {
            !name.is_empty()
                && name.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.')
                })
                && !name.starts_with('/')
                && !name.ends_with('/')
                && !name.contains("..")
                && !name.contains("//")
        });
    protected.then_some(target)
}

pub(super) fn verify_protected_authorization(
    bytes: &[u8],
    signature: &[u8],
    public_key: &[u8],
    authorization: &ProtectedAuthorization,
    candidate_author: &str,
    task_id: &str,
    generation: u64,
    release_owner_id: &str,
    repository: &str,
    target: &str,
    tree: &str,
    candidate_branch: &str,
    message: &str,
    expected_head: &str,
    candidate_base: &str,
    now: i64,
) -> bool {
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(bytes, signature)
        .is_ok()
        && authorization.policy == "scarlett-release-v1"
        && authorization.author_id == candidate_author
        && authorization.task_id == task_id
        && authorization.generation == generation
        && authorization.approver_id == release_owner_id
        && authorization.repository == repository
        && authorization.target
            == match target.strip_prefix("refs/heads/") {
                Some(target) => target,
                None => target,
            }
        && protected_target(&format!("refs/heads/{}", authorization.target))
            == Some(authorization.target.as_str())
        && authorization.candidate_branch == candidate_branch
        && is_candidate_target(&format!("refs/heads/{}", authorization.candidate_branch))
        && authorization.message == message
        && authorization.expected_head == expected_head
        && super::validate_revision(&authorization.expected_head).is_ok()
        && authorization.candidate_base == candidate_base
        && authorization.candidate_base == authorization.expected_head
        && super::validate_revision(&authorization.candidate_base).is_ok()
        && super::validate_revision(&authorization.tree).is_ok()
        && authorization.tree == tree
        && !authorization.author_id.trim().is_empty()
        && !authorization.approver_id.trim().is_empty()
        && authorization.approver_id.trim() == authorization.approver_id
        && authorization
            .approver_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'@'))
        && authorization.author_id != authorization.approver_id
        && !authorization.message.trim().is_empty()
        && authorization.expires > now
        && authorization.expires <= now.saturating_add(3600)
}

pub(super) async fn deliver_protected_effect<F, Fut>(
    probe: Command,
    push: Command,
    ambiguity_probe: Command,
    remote: &str,
    target: &str,
    expected_head: &str,
    commit: &str,
    already_published: bool,
    active: F,
) -> Result<(), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut active = active;
    if probe_effect_target(probe, remote, target, expected_head, commit, &mut active).await? {
        return Ok(());
    }
    if already_published {
        return Err(PublishError::EffectIdentityConflict);
    }
    push_verified(
        push,
        ambiguity_probe,
        remote,
        commit,
        target,
        expected_head,
        Some(expected_head),
        Some(commit),
        active,
    )
    .await
}

pub(super) async fn probe_effect_target<F, Fut>(
    mut command: Command,
    remote: &str,
    target: &str,
    expected_head: &str,
    candidate_commit: &str,
    active: &mut F,
) -> Result<bool, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let refs = run_bounded(
        {
            command.arg("ls-remote").arg(remote).arg(target);
            command
        },
        &[],
        active,
    )
    .await
    .map_err(|error| match error {
        PublishError::InactiveBinding | PublishError::Interrupted => error,
        _ => PublishError::RemoteProbeFailed,
    })?;
    let mut observed = None;
    for line in refs.lines() {
        let (oid, reference) = line
            .split_once('\t')
            .ok_or(PublishError::RemoteProbeFailed)?;
        if reference == target {
            super::validate_revision(oid).map_err(|_| PublishError::RemoteProbeFailed)?;
            if observed.replace(oid).is_some() {
                return Err(PublishError::RemoteProbeFailed);
            }
        }
    }
    match observed {
        Some(oid) if oid == candidate_commit => Ok(true),
        Some(oid) if oid == expected_head => Ok(false),
        Some(oid) => Err(PublishError::MovedParentAtDelivery {
            observed_parent: oid.to_owned(),
        }),
        None => Err(PublishError::RemoteProbeFailed),
    }
}

pub(super) fn check_protected_parent(
    refs: &str,
    target: &str,
    expected_parent: &str,
) -> Result<(), PublishError> {
    let mut target_oid = None;
    for line in refs.lines().filter(|line| !line.is_empty()) {
        let Some((oid, name)) = line.split_once('\t') else {
            return Err(PublishError::RemoteProbeFailed);
        };
        if name == target {
            super::validate_revision(oid).map_err(|_| PublishError::RemoteProbeFailed)?;
            if target_oid.replace(oid).is_some() {
                return Err(PublishError::RemoteProbeFailed);
            }
        }
    }
    if target_oid == Some(expected_parent) {
        Ok(())
    } else if let Some(observed_parent) = target_oid {
        Err(PublishError::MovedParentAtSeal {
            observed_parent: observed_parent.to_owned(),
        })
    } else {
        Err(PublishError::RemoteProbeFailed)
    }
}

pub(super) fn is_candidate_target(target: &str) -> bool {
    target
        .strip_prefix("refs/heads/scarlett/")
        .is_some_and(|name| {
            !name.is_empty()
                && name.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.')
                })
                && !name.starts_with('/')
                && !name.ends_with('/')
                && !name.contains("..")
                && !name.contains("//")
        })
}

pub(super) async fn push_verified<F, Fut>(
    command: Command,
    probe: Command,
    remote: &str,
    commit: &str,
    target: &str,
    pinned_parent: &str,
    protected_expected_head: Option<&str>,
    protected_candidate_commit: Option<&str>,
    mut active: F,
) -> Result<(), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !is_candidate_target(target)
        && !matches!(
            (
                target.strip_prefix("refs/heads/"),
                protected_target(target),
                protected_expected_head,
            ),
            (Some(branch), Some(protected), Some(_)) if branch == protected
        )
    {
        return Err(PublishError::ProtectedIntegrationRequiresReleaseOwner);
    }
    let mut command = AsyncCommand::from(command);
    command
        .arg("push")
        .arg("--porcelain")
        .arg(format!(
            "--force-with-lease={target}:{}",
            match protected_expected_head {
                Some(head) => head,
                None => "",
            }
        ))
        .arg(remote)
        .arg(format!("{commit}:{target}"));
    let mut probe = AsyncCommand::from(probe);
    probe.kill_on_drop(true);
    publish_push(
        &mut command,
        &mut probe,
        remote,
        target,
        match protected_expected_head {
            Some(head) => head,
            None => pinned_parent,
        },
        protected_expected_head.is_some(),
        protected_candidate_commit,
        &mut active,
    )
    .await
}

async fn observe_failed_push<F, Fut>(
    probe: &mut AsyncCommand,
    remote: &str,
    target: &str,
    pinned_parent: &str,
    protected: bool,
    protected_candidate_commit: Option<&str>,
    active: &mut F,
) -> Result<(), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let observed = if protected {
        observe_protected_target(
            probe,
            remote,
            target,
            pinned_parent,
            protected_candidate_commit,
            active,
        )
        .await
    } else {
        observe_target(probe, remote, target, pinned_parent, active).await
    };
    if let (true, Some(candidate), Ok(observed)) =
        (protected, protected_candidate_commit, &observed)
        && observed == candidate
    {
        return Ok(());
    }
    match observed {
        Ok(_) => Err(PublishError::PushFailed),
        Err(PublishError::InactiveBinding | PublishError::Interrupted) => {
            Err(PublishError::Interrupted)
        }
        Err(PublishError::TargetOccupied) => Err(PublishError::TargetOccupied),
        Err(error) => Err(error),
    }
}

async fn publish_push<F, Fut>(
    command: &mut AsyncCommand,
    probe: &mut AsyncCommand,
    remote: &str,
    target: &str,
    pinned_parent: &str,
    protected: bool,
    protected_candidate_commit: Option<&str>,
    active: &mut F,
) -> Result<(), PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !active().await {
        return Err(PublishError::InactiveBinding);
    }
    command.kill_on_drop(true).process_group(0);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| PublishError::GitStart(error.to_string()))?;
    let mut process_group = ProcessGroupGuard::new(&child);
    let deadline = tokio::time::sleep(Duration::from_secs(120));
    tokio::pin!(deadline);
    for _ in 0..=1200 {
        tokio::select! {
            status = child.wait() => match status {
                Ok(status) if status.success() => {
                    process_group.disarm();
                    return Ok(());
                }
                Ok(_) => {
                    process_group.stop();
                    return observe_failed_push(
                        probe,
                        remote,
                        target,
                        pinned_parent,
                        protected,
                        protected_candidate_commit,
                        active,
                    )
                    .await;
                }
                Err(_) => break,
            },
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if !active().await {
                    break;
                }
            }
            _ = &mut deadline => break,
        }
    }
    stop_process(&mut child, &mut process_group).await;
    Err(PublishError::Interrupted)
}

async fn observe_protected_target<F, Fut>(
    fetch: &mut AsyncCommand,
    remote: &str,
    target: &str,
    expected_head: &str,
    candidate_commit: Option<&str>,
    active: &mut F,
) -> Result<String, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !active().await {
        return Err(PublishError::InactiveBinding);
    }
    fetch.args(["ls-remote", "--symref", remote, "HEAD", target]);
    let refs = run_async_bounded(fetch, active)
        .await
        .map_err(|error| match error {
            PublishError::InactiveBinding | PublishError::Interrupted => error,
            _ => PublishError::RemoteProbeFailed,
        })?;
    if let Some(candidate_commit) = candidate_commit {
        let mut observed = None;
        for line in refs.lines() {
            let (oid, name) = line
                .split_once('\t')
                .ok_or(PublishError::RemoteProbeFailed)?;
            if name == target {
                super::validate_revision(oid).map_err(|_| PublishError::RemoteProbeFailed)?;
                if observed.replace(oid).is_some() {
                    return Err(PublishError::RemoteProbeFailed);
                }
            } else if name == "HEAD" {
                if let Some(reference) = oid.strip_prefix("ref: ") {
                    if !reference.starts_with("refs/heads/") {
                        return Err(PublishError::RemoteProbeFailed);
                    }
                } else {
                    super::validate_revision(oid).map_err(|_| PublishError::RemoteProbeFailed)?;
                }
            }
        }
        return match observed {
            Some(oid) if oid == candidate_commit => Ok(candidate_commit.to_owned()),
            Some(oid) if oid == expected_head => Ok(expected_head.to_owned()),
            Some(oid) => Err(PublishError::MovedParentAtDelivery {
                observed_parent: oid.to_owned(),
            }),
            None => Err(PublishError::RemoteProbeFailed),
        };
    }
    check_protected_parent(&refs, target, expected_head)?;
    Ok(expected_head.to_owned())
}

async fn observe_target<F, Fut>(
    fetch: &mut AsyncCommand,
    remote: &str,
    target: &str,
    pinned_parent: &str,
    active: &mut F,
) -> Result<String, PublishError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !active().await {
        return Err(PublishError::InactiveBinding);
    }
    fetch.args(["ls-remote", "--symref", remote, "HEAD", target]);
    let refs = run_async_bounded(fetch, active)
        .await
        .map_err(|error| match error {
            PublishError::InactiveBinding | PublishError::Interrupted => error,
            _ => PublishError::RemoteProbeFailed,
        })?;
    check_remote_parent(
        &refs,
        target,
        pinned_parent,
        super::MovedParentBoundary::Deliver,
    )
}

#[cfg(test)]
#[path = "../../../tests/pg/support/factory_schema.rs"]
pub(super) mod race_schema;

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;
    use serde_json::json;
    use std::cell::Cell;
    use std::fs;
    use std::path::Path;

    #[test]
    fn seal_probe_distinguishes_parent_movement_target_occupation_and_probe_failure() {
        let pinned = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let moved = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let base =
            format!("ref: refs/heads/main\tHEAD\n{pinned}\tHEAD\n{pinned}\trefs/heads/main\n");
        assert_eq!(
            check_remote_parent(
                &base,
                "refs/heads/change",
                pinned,
                MovedParentBoundary::Seal
            ),
            Ok(pinned.to_owned())
        );
        let direct_head = format!("{pinned}\tHEAD\n{pinned}\trefs/heads/main\n");
        assert_eq!(
            check_remote_parent(
                &direct_head,
                "refs/heads/change",
                pinned,
                MovedParentBoundary::Seal
            ),
            Err(PublishError::RemoteProbeFailed)
        );
        let moved_parent = base.replace(pinned, moved);
        assert_eq!(
            check_remote_parent(
                &moved_parent,
                "refs/heads/change",
                pinned,
                MovedParentBoundary::Seal
            ),
            Err(PublishError::MovedParentAtSeal {
                observed_parent: moved.to_owned()
            })
        );
        assert_eq!(
            check_remote_parent(
                &moved_parent,
                "refs/heads/change",
                pinned,
                MovedParentBoundary::Deliver
            ),
            Err(PublishError::MovedParentAtDelivery {
                observed_parent: moved.to_owned()
            })
        );
        let occupied = format!("{base}{pinned}\trefs/heads/change\n");
        assert_eq!(
            check_remote_parent(
                &occupied,
                "refs/heads/change",
                pinned,
                MovedParentBoundary::Seal
            ),
            Err(PublishError::TargetOccupied)
        );
        assert_eq!(
            check_remote_parent(&base, "refs/heads/main", pinned, MovedParentBoundary::Seal),
            Err(PublishError::TargetOccupied)
        );
        assert_eq!(
            check_remote_parent("", "refs/heads/change", pinned, MovedParentBoundary::Seal),
            Err(PublishError::RemoteProbeFailed)
        );
    }

    #[test]
    fn candidate_push_requires_the_repository_candidate_namespace() {
        for branch in [
            "main",
            "master",
            "develop",
            "trunk",
            "release/1.0",
            "release/stable/1",
        ] {
            assert!(protected_target(branch).is_some(), "{branch}");
        }
        for branch in [
            "feature/main",
            "release/",
            "release/../main",
            "release//stable",
        ] {
            assert!(protected_target(branch).is_none(), "{branch}");
        }

        for target in [
            "refs/heads/scarlett/task-42",
            "refs/heads/scarlett/review/change-1",
        ] {
            assert!(is_candidate_target(target), "{target}");
        }
        for target in [
            "refs/heads/main",
            "refs/heads/release/stable",
            "refs/heads/scarlett",
            "refs/heads/scarlett/",
        ] {
            assert!(!is_candidate_target(target), "{target}");
        }
    }

    #[test]
    fn protected_target_requires_full_head_reference_and_valid_branch_name() {
        for target in [
            "main",
            "refs/heads/main",
            "release/stable",
            "refs/heads/release/stable",
        ] {
            assert!(protected_target(target).is_some(), "{target}");
        }
        for target in [
            "refs/tags/main",
            "refs/heads/release/",
            "refs/heads/release/../main",
            "refs/heads/scarlett/feature",
        ] {
            assert!(protected_target(target).is_none(), "{target}");
        }
    }

    #[test]
    fn automated_publication_accepts_only_the_candidate_namespace() {
        for target in [
            "refs/heads/scarlett/work-123",
            "refs/heads/scarlett/review/change-1",
        ] {
            assert!(is_candidate_target(target), "{target}");
        }
        for target in [
            "refs/heads/main",
            "refs/heads/master",
            "refs/heads/release/stable",
            "refs/heads/scarlett",
            "refs/tags/scarlett/work-123",
            "refs/heads/scarlett/",
        ] {
            assert!(!is_candidate_target(target), "{target}");
        }
    }

    #[test]
    fn trusted_release_authorization_binds_distinct_people_and_expiry() {
        let now = 1_000;
        let authorization = ProtectedAuthorization {
            policy: "scarlett-release-v1".into(),
            repository: "https://example.test/repo.git".into(),
            target: "main".into(),
            candidate_branch: "scarlett/task-1".into(),
            task_id: "task-1".into(),
            generation: 7,
            expected_head: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            candidate_base: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            tree: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            author_id: "worker".into(),
            approver_id: "owner".into(),
            message: "release".into(),
            expires: 1_300,
        };
        let encoded = serde_json::to_vec(&authorization).expect("authorization encoding");
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[9; 32])
            .expect("fixed Ed25519 seed is valid");
        let signature = key.sign(&encoded);
        assert!(verify_protected_authorization(
            &encoded,
            signature.as_ref(),
            key.public_key().as_ref(),
            &authorization,
            "worker",
            "task-1",
            7,
            "owner",
            "https://example.test/repo.git",
            "main",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "scarlett/task-1",
            "release",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            now,
        ));
        assert!(!verify_protected_authorization(
            &encoded,
            signature.as_ref(),
            key.public_key().as_ref(),
            &authorization,
            "worker",
            "task-1",
            7,
            "owner",
            "https://example.test/repo.git",
            "main",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "scarlett/task-1",
            "release",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            1_301,
        ));
        let mut same_person = authorization.clone();
        same_person.approver_id = same_person.author_id.clone();
        let same_person_bytes =
            serde_json::to_vec(&same_person).expect("same-person authorization encoding");
        let same_person_signature = key.sign(&same_person_bytes);
        assert!(!verify_protected_authorization(
            &same_person_bytes,
            same_person_signature.as_ref(),
            key.public_key().as_ref(),
            &same_person,
            "worker",
            "task-1",
            7,
            "owner",
            "https://example.test/repo.git",
            "main",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "scarlett/task-1",
            "release",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            now,
        ));
        for (task_id, generation, release_owner_id) in [
            ("other-task", 7, "owner"),
            ("task-1", 8, "owner"),
            ("task-1", 7, "other-owner"),
        ] {
            assert!(!verify_protected_authorization(
                &encoded,
                signature.as_ref(),
                key.public_key().as_ref(),
                &authorization,
                "worker",
                task_id,
                generation,
                release_owner_id,
                "https://example.test/repo.git",
                "main",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "scarlett/task-1",
                "release",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                now,
            ));
        }
        for (repository, target, tree, branch, message, head) in [
            (
                "https://example.test/other.git",
                "main",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "scarlett/task-1",
                "release",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "https://example.test/repo.git",
                "release/stable",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "scarlett/task-1",
                "release",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "https://example.test/repo.git",
                "main",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "scarlett/task-2",
                "release",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "https://example.test/repo.git",
                "main",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "scarlett/task-1",
                "different message",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "https://example.test/repo.git",
                "main",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "scarlett/task-1",
                "release",
                "cccccccccccccccccccccccccccccccccccccccc",
            ),
            (
                "https://example.test/repo.git",
                "main",
                "cccccccccccccccccccccccccccccccccccccccc",
                "scarlett/task-1",
                "release",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
        ] {
            assert!(!verify_protected_authorization(
                &encoded,
                signature.as_ref(),
                key.public_key().as_ref(),
                &authorization,
                "worker",
                "task-1",
                7,
                "owner",
                repository,
                target,
                tree,
                branch,
                message,
                head,
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                now,
            ));
        }
    }

    #[test]
    fn protected_parent_requires_exact_authorized_head() {
        let target = "refs/heads/main";
        let parent = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            check_protected_parent(&format!("{parent}\t{target}\n"), target, parent),
            Ok(())
        );
        assert_eq!(
            check_protected_parent(
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\trefs/heads/main\n",
                target,
                parent,
            ),
            Err(PublishError::MovedParentAtSeal {
                observed_parent: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
            })
        );
        assert_eq!(
            check_protected_parent("", target, parent),
            Err(PublishError::RemoteProbeFailed)
        );
    }

    #[test]
    fn automated_publication_rejects_protected_push_before_starting_git() {
        let expected_head = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        for (target, protected_expected_head) in [
            ("refs/heads/main", None),
            ("refs/heads/not-protected", Some(expected_head)),
            ("refs/tags/main", Some(expected_head)),
            ("main", Some(expected_head)),
            ("refs/heads/release/../main", Some(expected_head)),
        ] {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(push_verified(
                    Command::new("/definitely/not/a/git/executable"),
                    Command::new("/definitely/not/a/git/executable"),
                    "https://example.test/repo.git",
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    target,
                    expected_head,
                    protected_expected_head,
                    None,
                    || std::future::ready(true),
                ));
            assert_eq!(
                result,
                Err(PublishError::ProtectedIntegrationRequiresReleaseOwner),
                "{target}"
            );
        }
    }

    #[tokio::test]
    async fn failed_protected_probe_without_candidate_cannot_confirm_publication() {
        let expected_head = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let result = push_verified(
            Command::new("/bin/false"),
            Command::new("/bin/false"),
            "origin",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "refs/heads/main",
            expected_head,
            Some(expected_head),
            None,
            || std::future::ready(true),
        )
        .await;
        assert_eq!(result, Err(PublishError::RemoteProbeFailed));
    }

    #[tokio::test]
    async fn failed_remote_probe_is_not_classified_as_parent_movement() {
        let mut fetch = AsyncCommand::new("/usr/bin/git");
        let error = observe_target(
            &mut fetch,
            "file:///nonexistent/scarlett-parent-probe.git",
            "refs/heads/change",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &mut || std::future::ready(true),
        )
        .await
        .expect_err("transport failure must fail closed");
        assert_eq!(error, PublishError::RemoteProbeFailed);
    }

    fn binding<'a>() -> ReceiptBinding<'a> {
        ReceiptBinding {
            task_id: "task-1",
            generation: 4,
            worker_id: "worker-a",
            tree: "a".repeat(40).leak(),
            base: "b".repeat(40).leak(),
            branch: "workers/change-1",
            repository: "https://example.test/repo.git",
            package: "scarlett",
            passed: 3,
            toolchain: "stable-2026-12-01",
            artifact_id: "artifact-1",
            public_key: &[0; 32],
            signature: &[0; 64],
            now: 100,
        }
    }

    fn verify_signed_typed(
        bytes: &[u8],
        binding: ReceiptBinding<'_>,
    ) -> Result<(), ReceiptRejection> {
        let seed = [7; 32];
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed)
            .expect("fixed Ed25519 seed is valid");
        let signature = key.sign(bytes);
        verify_receipt(
            bytes,
            ReceiptBinding {
                public_key: key.public_key().as_ref(),
                signature: signature.as_ref(),
                ..binding
            },
        )
    }

    fn verify_signed(bytes: &[u8], binding: ReceiptBinding<'_>) -> Result<(), String> {
        verify_signed_typed(bytes, binding).map_err(|rejection| rejection.message().to_owned())
    }

    fn receipt(binding: ReceiptBinding<'_>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "policy":"scarlett-cargo-v1",
            "task_id":binding.task_id,
            "generation":binding.generation,
            "worker_id":binding.worker_id,
            "author_id":binding.worker_id,
            "reviewer_id":format!("ed25519:{}", blake3::hash(ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).expect("valid seed").public_key().as_ref()).to_hex()),
            "tree":binding.tree,
            "base":binding.base,
            "branch":binding.branch,
            "repository":binding.repository,
            "package":binding.package,
            "passed":binding.passed,
            "failed":0,
            "ignored":0,
            "approved":true,
            "formatted":true,
            "toolchain":binding.toolchain,
            "expires":200,
            "artifact_id":binding.artifact_id
        }))
        .expect("test receipt serializes")
    }

    #[test]
    fn signed_receipt_accepts_distinct_clause_evidence_and_rejects_unknown_levels() {
        let expected = binding();
        let mut value: serde_json::Value =
            serde_json::from_slice(&receipt(expected)).expect("valid receipt");
        value["clause_evidence"] = json!({"first": "tested", "second": "proven"});
        let bytes = serde_json::to_vec(&value).expect("valid receipt");
        assert!(verify_signed_typed(&bytes, expected).is_ok());
        value["clause_evidence"]["first"] = json!("unknown");
        let bytes = serde_json::to_vec(&value).expect("valid receipt");
        assert_eq!(verify_signed_typed(&bytes, expected), Err(ReceiptRejection::InvalidReceipt));
    }

    #[test]
    fn signed_receipt_rejects_another_reviewer_identity() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed_typed(&bytes, expected).is_ok());
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid receipt");
        value["reviewer_id"] = json!("another-reviewer");
        let changed = serde_json::to_vec(&value).expect("valid JSON");
        assert_eq!(verify_signed_typed(&changed, expected), Err(ReceiptRejection::Mismatch));
    }

    #[test]
    fn receipt_binds_tree_base_worker_generation_and_artifact_bytes() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        for (key, replacement) in [
            ("tree", json!("c".repeat(40))),
            ("base", json!("d".repeat(40))),
            ("worker_id", json!("worker-b")),
            ("generation", json!(3)),
            ("artifact_id", json!("different-artifact")),
        ] {
            let mut changed_value: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            changed_value[key] = replacement;
            let changed = serde_json::to_vec(&changed_value).expect("test JSON serializes");
            let code = verify_signed_typed(&changed, expected)
                .expect_err("mutated receipt must be rejected")
                .code();
            let expected_code = match key {
                "tree" => "tree",
                "worker_id" => "authority",
                "generation" => "stale",
                _ => "mismatch",
            };
            assert_eq!(code, expected_code, "{key}");
        }
    }

    #[test]
    fn receipt_requires_test_evidence_and_exact_toolchain_and_branch() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        let mut missing_evidence: serde_json::Value =
            serde_json::from_slice(&bytes).expect("valid JSON");
        missing_evidence
            .as_object_mut()
            .expect("receipt is an object")
            .remove("passed");
        let missing_evidence = serde_json::to_vec(&missing_evidence).expect("test JSON serializes");
        assert_eq!(
            verify_signed_typed(&missing_evidence, expected)
                .expect_err("missing evidence must reject")
                .code(),
            "missing_binding"
        );

        let mut zero_evidence: serde_json::Value =
            serde_json::from_slice(&bytes).expect("valid JSON");
        zero_evidence["passed"] = json!(0);
        let zero_evidence = serde_json::to_vec(&zero_evidence).expect("test JSON serializes");
        assert_eq!(
            verify_signed_typed(&zero_evidence, expected)
                .expect_err("zero test evidence must reject")
                .code(),
            "mismatch"
        );

        let wrong_toolchain = ReceiptBinding {
            toolchain: "stable-2026-11-01",
            ..expected
        };
        assert_eq!(
            verify_signed_typed(&bytes, wrong_toolchain)
                .expect_err("toolchain binding must match")
                .code(),
            "mismatch"
        );

        let wrong_branch = ReceiptBinding {
            branch: "workers/other-change",
            ..expected
        };
        assert_eq!(
            verify_signed_typed(&bytes, wrong_branch)
                .expect_err("branch binding must match")
                .code(),
            "mismatch"
        );
    }

    #[test]
    fn receipt_rejects_missing_mandatory_bindings_during_acceptance() {
        let expected = binding();
        let bytes = receipt(expected);
        let base: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
        for key in [
            "policy",
            "task_id",
            "generation",
            "worker_id",
            "author_id",
            "reviewer_id",
            "tree",
            "base",
            "branch",
            "repository",
            "package",
            "passed",
            "failed",
            "ignored",
            "approved",
            "formatted",
            "toolchain",
            "expires",
            "artifact_id",
        ] {
            let mut missing = base.clone();
            missing
                .as_object_mut()
                .expect("receipt is an object")
                .remove(key);
            let missing = serde_json::to_vec(&missing).expect("test JSON serializes");
            assert!(
                matches!(
                    parse_receipt(&missing),
                    Err(ReceiptRejection::MissingBinding)
                ),
                "{key} must be mandatory"
            );
            assert_eq!(
                verify_signed_typed(&missing, expected)
                    .expect_err("missing mandatory binding must reject")
                    .code(),
                "missing_binding",
                "{key}"
            );
        }

        for key in [
            "policy",
            "task_id",
            "worker_id",
            "author_id",
            "reviewer_id",
            "tree",
            "base",
            "branch",
            "repository",
            "package",
            "toolchain",
            "artifact_id",
        ] {
            let mut blank = base.clone();
            blank[key] = json!("  \t ");
            let blank = serde_json::to_vec(&blank).expect("test JSON serializes");
            assert!(
                matches!(parse_receipt(&blank), Err(ReceiptRejection::MissingBinding)),
                "{key} must not be blank"
            );
            assert_eq!(
                verify_signed_typed(&blank, expected)
                    .expect_err("blank mandatory binding must reject")
                    .code(),
                "missing_binding",
                "{key}"
            );
        }

        let mut null_required = base;
        null_required["approved"] = serde_json::Value::Null;
        let null_required = serde_json::to_vec(&null_required).expect("test JSON serializes");
        assert!(matches!(
            parse_receipt(&null_required),
            Err(ReceiptRejection::MissingBinding)
        ));

        for key in ["author_id", "reviewer_id"] {
            let mut missing_identity: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            missing_identity
                .as_object_mut()
                .expect("receipt is an object")
                .remove(key);
            let missing_identity =
                serde_json::to_vec(&missing_identity).expect("test JSON serializes");
            assert_eq!(
                verify_signed_typed(&missing_identity, expected)
                    .expect_err("author and reviewer are mandatory")
                    .code(),
                "missing_binding",
                "{key}"
            );

            let mut blank_identity: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            blank_identity[key] = json!("  \t ");
            let blank_identity = serde_json::to_vec(&blank_identity).expect("test JSON serializes");
            assert_eq!(
                verify_signed_typed(&blank_identity, expected)
                    .expect_err("author and reviewer cannot be blank")
                    .code(),
                "missing_binding",
                "{key}"
            );
        }
    }

    #[test]
    fn receipt_classifies_identity_mismatch_and_expiry_as_typed_rejections() {
        let expected = binding();
        let base: serde_json::Value =
            serde_json::from_slice(&receipt(expected)).expect("valid JSON");

        let mut wrong_identity = base.clone();
        wrong_identity["task_id"] = json!("other-task");
        let wrong_identity = serde_json::to_vec(&wrong_identity).expect("test JSON serializes");
        let parsed = parse_receipt(&wrong_identity).expect("receipt schema is complete");
        assert_eq!(
            receipt_rejection(&parsed, expected, true),
            ReceiptRejection::IdentityMismatch
        );
        assert_eq!(
            verify_signed_typed(&wrong_identity, expected)
                .expect_err("receipt task identity must match")
                .code(),
            "identity_mismatch"
        );

        let mut expired = base;
        expired["expires"] = json!(expected.now);
        let expired = serde_json::to_vec(&expired).expect("test JSON serializes");
        let expired = parse_receipt(&expired).expect("receipt schema is complete");
        assert_eq!(
            receipt_rejection(&expired, expected, false),
            ReceiptRejection::Expiry
        );
    }

    #[test]
    fn receipt_requires_fresh_approval_and_exact_schema() {
        let expected = binding();
        let bytes = receipt(expected);
        let mut stale: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
        stale["generation"] = json!(expected.generation - 1);
        let stale = serde_json::to_vec(&stale).expect("test JSON serializes");
        assert_eq!(
            verify_signed_typed(&stale, expected)
                .expect_err("a receipt from a superseded generation must reject")
                .code(),
            "stale"
        );

        for expires in [100, 3701] {
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
            value["expires"] = json!(expires);
            let changed = serde_json::to_vec(&value).expect("test JSON serializes");
            assert_eq!(
                verify_signed_typed(&changed, expected)
                    .expect_err("expired receipts must be rejected")
                    .code(),
                "expiry",
            );
        }
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
        value["unexpected"] = json!(true);
        let changed = serde_json::to_vec(&value).expect("test JSON serializes");
        assert_eq!(
            verify_signed_typed(&changed, expected)
                .expect_err("unknown receipt fields must be rejected")
                .code(),
            "invalid_receipt"
        );
        let wrong_key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[8; 32])
            .expect("fixed Ed25519 seed is valid");
        let mut invalid_signature = expected;
        invalid_signature.signature = &[0; 64];
        invalid_signature.public_key = wrong_key.public_key().as_ref();
        assert_eq!(
            verify_receipt(&bytes, invalid_signature)
                .expect_err("an untrusted key cannot authorize publication")
                .code(),
            "invalid_signature"
        );
    }

    #[test]
    fn receipt_validates_optional_required_tests() {
        let expected = binding();
        let base: serde_json::Value =
            serde_json::from_slice(&receipt(expected)).expect("valid JSON");
        let with = |names: serde_json::Value| {
            let mut value = base.clone();
            value["required_tests"] = names;
            serde_json::to_vec(&value).expect("test JSON serializes")
        };
        // Absent remains valid; the fixture's signed shape must not regress.
        assert!(verify_signed(&receipt(expected), expected).is_ok());
        assert!(verify_signed(&with(json!(["adds_pair"])), expected).is_ok());
        assert!(verify_signed(&with(json!(["adds_pair", "regression"])), expected).is_ok());
        assert_eq!(
            verify_signed_typed(&with(json!([])), expected)
                .expect_err("an empty required test list must reject")
                .code(),
            "mismatch"
        );
        let names: Vec<_> = (0..33).map(|i| format!("test_{i}")).collect();
        assert!(!required_tests_valid(Some(&names), 33));
        // binding.passed is 3, so four required tests cannot be covered.
        assert_eq!(
            verify_signed_typed(&with(json!(["a", "b", "c", "d"])), expected)
                .expect_err("required tests cannot exceed passing evidence")
                .code(),
            "mismatch"
        );
        for names in [
            json!(["adds_pair", "adds_pair"]),
            json!([""]),
            json!(["   "]),
        ] {
            assert_eq!(
                verify_signed_typed(&with(names), expected)
                    .expect_err("invalid required test names must reject")
                    .code(),
                "mismatch"
            );
        }
    }

    #[test]
    fn receipt_classifies_each_signed_rejection_reason_distinctly() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        let mutate = |key: &str, value: serde_json::Value| {
            let mut value_json: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            value_json[key] = value;
            serde_json::to_vec(&value_json).expect("test JSON serializes")
        };
        let code_for = |bytes: &[u8], binding: ReceiptBinding<'_>| {
            verify_signed_typed(bytes, binding)
                .expect_err("a mutated receipt must be rejected")
                .code()
        };
        let err_for = |bytes: &[u8], binding: ReceiptBinding<'_>| {
            verify_signed(bytes, binding).expect_err("a mutated receipt must be rejected")
        };

        // Wrong policy: signed under an unaccepted policy schema.
        assert_eq!(
            err_for(&mutate("policy", json!("scarlett-cargo-v0")), expected),
            "Verification receipt policy is not scarlett-cargo-v1"
        );
        assert_eq!(
            code_for(&mutate("policy", json!("scarlett-cargo-v0")), expected),
            "policy"
        );

        // Wrong tree: signed for a different worktree than the one published.
        assert_eq!(
            err_for(&mutate("tree", json!("c".repeat(40))), expected),
            "Verification receipt tree does not match the published tree"
        );
        assert_eq!(
            code_for(&mutate("tree", json!("c".repeat(40))), expected),
            "tree"
        );

        // Authority: wrong worker, or the independent approval bit unset.
        assert_eq!(
            err_for(&mutate("worker_id", json!("worker-b")), expected),
            "Verification receipt worker approval does not authorize this publication"
        );
        assert_eq!(
            code_for(&mutate("worker_id", json!("worker-b")), expected),
            "authority"
        );
        assert_eq!(
            err_for(&mutate("author_id", json!("worker-b")), expected),
            "Verification receipt author does not match the candidate worker"
        );
        let wrong_author = mutate("author_id", json!("worker-b"));
        let wrong_author = parse_receipt(&wrong_author).expect("receipt schema is complete");
        assert_eq!(
            receipt_rejection(&wrong_author, expected, true).code(),
            "author_mismatch"
        );
        assert_eq!(
            code_for(&mutate("author_id", json!("worker-b")), expected),
            "author_mismatch"
        );
        assert_eq!(
            err_for(&mutate("reviewer_id", json!("worker-a")), expected),
            "Verification receipt author and reviewer must differ"
        );
        let self_review = mutate("reviewer_id", json!("worker-a"));
        assert_eq!(
            verify_signed_typed(&self_review, expected)
                .expect_err("the candidate author cannot review their own work")
                .code(),
            "author_reviewer_conflict"
        );
        assert_eq!(code_for(&self_review, expected), "author_reviewer_conflict");
        assert_eq!(
            err_for(&mutate("approved", json!(false)), expected),
            "Verification receipt worker approval does not authorize this publication"
        );
        assert_eq!(
            code_for(&mutate("approved", json!(false)), expected),
            "authority"
        );

        // Signed stale: expired evidence, or evidence fenced by an older
        // generation lease than the current one.
        assert_eq!(
            err_for(&mutate("expires", json!(100)), expected),
            "Verification receipt is outside the accepted expiry window"
        );
        assert_eq!(code_for(&mutate("expires", json!(100)), expected), "expiry");
        let superseded = ReceiptBinding {
            generation: 5,
            ..expected
        };
        assert_eq!(
            err_for(&bytes, superseded),
            "Verification receipt is fenced by a newer generation"
        );
        assert_eq!(code_for(&bytes, superseded), "stale");

        assert_eq!(
            err_for(&mutate("task_id", json!("task-2")), expected),
            "Verification receipt does not match this publication"
        );
        assert_eq!(
            code_for(&mutate("task_id", json!("task-2")), expected),
            "identity_mismatch"
        );

        // Every other bound field falls into the catch-all mismatch reason.
        for (key, replacement) in [
            ("base", json!("d".repeat(40))),
            ("branch", json!("workers/other")),
            ("repository", json!("https://example.test/other.git")),
            ("package", json!("other")),
            ("toolchain", json!("stable-2026-11-01")),
            ("artifact_id", json!("artifact-2")),
        ] {
            assert_eq!(
                err_for(&mutate(key, replacement.clone()), expected),
                "Verification receipt does not match this publication",
                "{key}"
            );
            assert_eq!(
                code_for(&mutate(key, json!(replacement)), expected),
                "mismatch",
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn publish_push_revokes_before_spawn_and_interrupts_a_running_push() {
        let mut never = || std::future::ready(false);
        let mut command = AsyncCommand::new("/nonexistent");
        let mut probe = AsyncCommand::new("/nonexistent");
        command.kill_on_drop(true);
        let parent = "a".repeat(40);
        let result = publish_push(
            &mut command,
            &mut probe,
            "origin",
            "refs/heads/x",
            &parent,
            false,
            None,
            &mut never,
        )
        .await;
        assert_eq!(result, Err(PublishError::InactiveBinding));

        let first = Cell::new(true);
        let mut command = AsyncCommand::new("/usr/bin/sleep");
        command.arg("5").kill_on_drop(true);
        let mut probe = AsyncCommand::new("/nonexistent");
        let result = publish_push(
            &mut command,
            &mut probe,
            "origin",
            "refs/heads/x",
            &parent,
            false,
            None,
            &mut || std::future::ready(first.replace(false)),
        )
        .await;
        assert_eq!(result, Err(PublishError::Interrupted));
    }

    #[tokio::test]
    async fn bounded_git_runner_caps_output_and_interrupts_cancelled_process() {
        let mut active = || std::future::ready(true);
        let mut oversized_command = Command::new("/usr/bin/head");
        oversized_command.args(["-c", "65537", "/dev/zero"]);
        let oversized = run_bounded(oversized_command, &[], &mut active).await;
        assert!(matches!(oversized, Err(PublishError::OutputLimitExceeded)));

        let first = Cell::new(true);
        let mut active = || std::future::ready(first.replace(false));
        let mut interrupted_command = Command::new("/usr/bin/sleep");
        interrupted_command.arg("5");
        let interrupted = run_bounded(interrupted_command, &[], &mut active).await;
        assert!(matches!(interrupted, Err(PublishError::Interrupted)));
    }

    #[tokio::test]
    async fn publish_race_rejects_moved_target_and_requires_reverification()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let lab_path = lab.path();
        let seed = lab_path.join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let revision = git_output(&seed, &["rev-parse", "HEAD"])?;
        let bare = lab_path.join("trusted-fixture.git");
        git_output(
            lab_path,
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/scarlett/race";
        let remote = bare.to_str().ok_or("invalid path")?;
        let push_command = || {
            let mut command = Command::new("/usr/bin/timeout");
            command
                .args(["--kill-after=5s", "120s", "/usr/bin/git"])
                .current_dir(&seed)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_NO_REPLACE_OBJECTS", "1")
                .env("GIT_ATTR_NOSYSTEM", "1")
                .env("GIT_ALLOW_PROTOCOL", "file")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "submodule.recurse=false",
                    "-c",
                    "http.followRedirects=false",
                    "-c",
                    "http.lowSpeedLimit=1024",
                    "-c",
                    "http.lowSpeedTime=30",
                ]);
            command
        };
        fs::write(seed.join("value.txt"), "patched\n")?;
        git_output(&seed, &["commit", "-qam", "verified change"])?;
        let commit = git_output(&seed, &["rev-parse", "HEAD"])?;
        let tree = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        let push = || async {
            push_verified(
                push_command(),
                push_command(),
                remote,
                &commit,
                target,
                &revision,
                None,
                None,
                || async { true },
            )
            .await
        };
        assert!(git_output(&seed, &["ls-remote", remote, target])?.is_empty());
        // A fast-forward would succeed without the exact empty lease.
        git_output(&bare, &["update-ref", target, &revision])?;
        let moved = push().await.expect_err("a competing creation must win");
        assert_eq!(moved, PublishError::TargetOccupied);
        assert_eq!(git_output(&bare, &["rev-parse", target])?, revision);
        git_output(&bare, &["update-ref", "-d", target])?;
        push().await.expect("empty target push succeeds");
        assert_eq!(git_output(&bare, &["rev-parse", target])?, commit);
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{target}^")])?,
            revision
        );
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{target}^{{tree}}")])?,
            tree
        );
        Ok(())
    }

    use super::super::loopback_tests::loopback_remote;

    /// Commits a candidate patch with pinned dates so two same-base candidates
    /// produce distinct commit hashes.
    fn candidate_commit(
        seed: &Path,
        name: &str,
        date: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        fs::write(seed.join("value.txt"), format!("{name}\n"))?;
        let status = Command::new("git")
            .current_dir(seed)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .args(["commit", "-qam", name])
            .status()?;
        if !status.success() {
            return Err(format!("candidate commit {name} failed").into());
        }
        git_output(seed, &["rev-parse", "HEAD"])
    }

    #[allow(clippy::too_many_arguments)]
    fn race_binding<'a>(
        remote: &'a str,
        expected_head: &'a str,
        tree: &'a str,
        artifact: &'a str,
        generation: u64,
    ) -> ReceiptBinding<'a> {
        ReceiptBinding {
            task_id: "task-1",
            generation,
            worker_id: "worker-a",
            tree,
            base: expected_head,
            branch: "workers/change-1",
            repository: remote,
            package: "scarlett",
            passed: 3,
            toolchain: "stable-2026-12-01",
            artifact_id: artifact,
            public_key: &[0; 32],
            signature: &[0; 64],
            now: 100,
        }
    }

    #[tokio::test]
    async fn published_effect_replay_probes_exact_commit_without_starting_a_push()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let candidate = candidate_commit(&seed, "protected-effect", "@1700000002 +0000")?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/main";
        git_output(&bare, &["update-ref", target, &candidate])?;
        let remote = bare.to_str().ok_or("bare path is not UTF-8")?;
        let mut probe = Command::new("git");
        probe
            .current_dir(&seed)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        let never_push = Command::new("/definitely/not/a/git/executable");
        let never_probe_after_push = Command::new("/definitely/not/a/git/executable");
        let result = deliver_protected_effect(
            probe,
            never_push,
            never_probe_after_push,
            &remote,
            target,
            &expected_head,
            &candidate,
            true,
            || std::future::ready(true),
        )
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(git_output(&bare, &["rev-parse", target])?, candidate);
        Ok(())
    }

    #[tokio::test]
    async fn published_effect_replay_conflicts_when_target_no_longer_matches()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let candidate = candidate_commit(&seed, "removed-effect", "@1700000004 +0000")?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/main";
        git_output(&bare, &["update-ref", target, &expected_head])?;
        let remote = bare.to_str().ok_or("bare path is not UTF-8")?;
        let mut probe = Command::new("git");
        probe
            .current_dir(&seed)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        let result = deliver_protected_effect(
            probe,
            Command::new("/definitely/not/a/git/executable"),
            Command::new("/definitely/not/a/git/executable"),
            remote,
            target,
            &expected_head,
            &candidate,
            true,
            || std::future::ready(true),
        )
        .await;
        assert_eq!(result, Err(PublishError::EffectIdentityConflict));
        assert_eq!(git_output(&bare, &["rev-parse", target])?, expected_head);
        Ok(())
    }

    #[tokio::test]
    async fn protected_push_does_not_reconcile_without_observed_expected_candidate()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let candidate = candidate_commit(&seed, "unpublished", "@1700000005 +0000")?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/main";
        git_output(&bare, &["update-ref", target, &expected_head])?;
        let remote = bare.to_str().ok_or("bare path is not UTF-8")?;
        for expected_candidate in [Some(candidate.as_str()), None] {
            let mut probe = Command::new("git");
            probe
                .current_dir(&seed)
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null");
            let result = push_verified(
                Command::new("/bin/false"),
                probe,
                remote,
                &candidate,
                target,
                &expected_head,
                Some(&expected_head),
                expected_candidate,
                || std::future::ready(true),
            )
            .await;
            assert_eq!(result, Err(PublishError::PushFailed));
        }
        assert_eq!(git_output(&bare, &["rev-parse", target])?, expected_head);
        Ok(())
    }

    #[tokio::test]
    async fn protected_push_succeeds_when_git_confirms_push()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let candidate = candidate_commit(&seed, "confirmed-protected-push", "@1700000007 +0000")?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/main";
        git_output(&bare, &["update-ref", target, &expected_head])?;
        let remote = bare.to_str().ok_or("bare path is not UTF-8")?;
        let git = || {
            let mut command = Command::new("git");
            command
                .current_dir(&seed)
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null");
            command
        };
        push_verified(
            git(),
            git(),
            remote,
            &candidate,
            target,
            &expected_head,
            Some(&expected_head),
            Some(&candidate),
            || std::future::ready(true),
        )
        .await?;
        assert_eq!(git_output(&bare, &["rev-parse", target])?, candidate);
        Ok(())
    }

    #[tokio::test]
    async fn protected_push_without_candidate_evidence_rejects_already_published_candidate()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let candidate = candidate_commit(&seed, "already-remote", "@1700000006 +0000")?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/main";
        git_output(&bare, &["update-ref", target, &expected_head])?;
        let remote = bare.to_str().ok_or("bare path is not UTF-8")?;
        let push_wrapper = lab.path().join("publish-then-fail");
        fs::write(
            &push_wrapper,
            "#!/bin/sh\n/usr/bin/git --git-dir \"$SCARLETT_TEST_BARE_REPO\" update-ref \"$SCARLETT_TEST_TARGET\" \"$SCARLETT_TEST_CANDIDATE\" || exit $?\nexit 1\n",
        )?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&push_wrapper, fs::Permissions::from_mode(0o755))?;
        let mut push = Command::new(&push_wrapper);
        push.env("SCARLETT_TEST_BARE_REPO", &bare);
        push.env("SCARLETT_TEST_TARGET", target);
        push.env("SCARLETT_TEST_CANDIDATE", &candidate);
        let mut probe = Command::new("git");
        probe
            .current_dir(&seed)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        let result = push_verified(
            push,
            probe,
            remote,
            &candidate,
            target,
            &expected_head,
            Some(&expected_head),
            None,
            || std::future::ready(true),
        )
        .await;
        assert_eq!(
            result,
            Err(PublishError::MovedParentAtSeal {
                observed_parent: candidate.clone(),
            })
        );
        assert_eq!(git_output(&bare, &["rev-parse", target])?, candidate);
        Ok(())
    }

    #[tokio::test]
    async fn ambiguous_prepared_delivery_reconciles_when_exact_commit_is_remote_head()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let candidate = candidate_commit(&seed, "prepared-effect", "@1700000003 +0000")?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let target = "refs/heads/main";
        git_output(&bare, &["symbolic-ref", "HEAD", target])?;
        git_output(&bare, &["update-ref", target, &expected_head])?;
        let remote = bare.to_str().ok_or("bare path is not UTF-8")?;
        let push_wrapper = lab.path().join("push-then-fail");
        let wrapper_marker = lab.path().join("push-completed");
        fs::write(
            &push_wrapper,
            "#!/bin/sh\n/usr/bin/git \"$@\" || exit $?\nprintf pushed > \"$SCARLETT_TEST_PUSH_MARKER\"\nexit 1\n",
        )?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&push_wrapper, fs::Permissions::from_mode(0o755))?;
        let probe = || {
            let mut command = Command::new("/usr/bin/git");
            command.current_dir(&seed).env_clear();
            command.env("GIT_CONFIG_NOSYSTEM", "1");
            command.env("GIT_CONFIG_GLOBAL", "/dev/null");
            command.env("GIT_TERMINAL_PROMPT", "0");
            command.env("GIT_ALLOW_PROTOCOL", "file");
            command.args(["-c", "core.hooksPath=/dev/null"]);
            command
        };
        let mut active = || async { true };
        assert!(
            !probe_effect_target(
                probe(),
                &remote,
                target,
                &expected_head,
                &candidate,
                &mut active,
            )
            .await?
        );
        let mut push = Command::new(&push_wrapper);
        push.current_dir(&seed);
        push.env_clear();
        push.env("GIT_CONFIG_NOSYSTEM", "1");
        push.env("GIT_CONFIG_GLOBAL", "/dev/null");
        push.env("GIT_TERMINAL_PROMPT", "0");
        push.env("GIT_ALLOW_PROTOCOL", "file");
        push.env("SCARLETT_TEST_PUSH_MARKER", &wrapper_marker);
        let result = push_verified(
            push,
            probe(),
            &remote,
            &candidate,
            target,
            &expected_head,
            Some(&expected_head),
            Some(&candidate),
            || async { true },
        )
        .await;
        assert_eq!(result, Ok(()));
        assert!(
            wrapper_marker.is_file(),
            "wrapper must push before returning its deliberate failure"
        );
        assert_eq!(git_output(&bare, &["rev-parse", target])?, candidate);
        assert!(
            probe_effect_target(
                probe(),
                &remote,
                target,
                &expected_head,
                &candidate,
                &mut active,
            )
            .await?
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback PostgreSQL"]
    async fn sealed_candidates_requeue_and_reverify_only_against_the_winning_parent()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::funding_policy::{FundedRun, FundingPolicy};
        use crate::pg::{factory_attempt_archive as archive, work_item_funding as funding};
        use crate::run_start::lineage::{self, PendingAttemptIdentity};
        use std::future::ready;

        let lab = tempfile::tempdir()?;
        let seed = lab.path().join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        git_output(&seed, &["branch", "-M", "main"])?;
        let base = git_output(&seed, &["rev-parse", "HEAD"])?;
        let bare = lab.path().join("trusted-fixture.git");
        git_output(
            lab.path(),
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path")?,
                bare.to_str().ok_or("bare path")?,
            ],
        )?;
        let (_daemon, remote) = loopback_remote(lab.path(), "trusted-fixture.git")?;
        let target = "refs/heads/main";

        super::race_schema::with_factory_pool("protected_race", |pool, _| async move {
            sqlx::query(
                "CREATE TABLE factory_run_bindings (
                    id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
                    work_item_id text NOT NULL, status text NOT NULL,
                    created_at timestamptz NOT NULL)"
            ).execute(&pool).await?;
            let mut tx = pool.begin().await?;
            funding::ensure_schema_in(&mut tx).await?;
            archive::ensure_schema_in(&mut tx).await?;
            tx.commit().await?;

            let mut candidates = Vec::new();
            for lane in 1..=4 {
                let item = format!("candidate-{lane}");
                let id = format!("c9120000-0000-4000-8000-{lane:012}");
                git_output(&seed, &["reset", "--hard", &base])?;
                let commit = candidate_commit(&seed, &item, &format!("@170000000{lane} +0000"))?;
                let tree = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
                let binding = race_binding(&remote, &base, &tree, &item, 1);
                let evidence = receipt(binding);
                verify_signed(&evidence, binding)?;
                sqlx::query("INSERT INTO factory_run_bindings VALUES ($1::uuid, 'org', 'project', $2, 'active', now())")
                    .bind(&id).bind(&item).execute(&pool).await?;
                sqlx::query(
                    "INSERT INTO factory_pending_starts
                     (id, org_id, factory_project_id, binding_id, kickoff_key, status, attempts,
                      claim_generation, lease_owner, lease_expires_at, available_at, work_item_generation, created_at, updated_at)
                     VALUES ($1::uuid,'org','project',$1::uuid::text,$2,'leased',1,1,'owner',now()+interval '5 minutes',now(),1,now(),now())"
                ).bind(&id).bind(&item).execute(&pool).await?;
                let mut tx = pool.begin().await?;
                assert!(lineage::bind_initial_attempt(&mut *tx, &PendingAttemptIdentity {
                    pending_start_id: id.clone(), org_id: "org".into(), factory_project_id: "project".into(),
                    work_item_id: item.clone(), lease_owner: "owner".into(), claim_generation: 1,
                }, &base, 1).await?);
                tx.commit().await?;
                let identity = funding::AttemptIdentity {
                    pending_start_id: id, org_id: "org".into(), factory_project_id: "project".into(),
                    work_item_id: item.clone(), work_item_generation: 1, attempt_ordinal: 1,
                    parent: Some(base.clone()), lease_owner: "owner".into(), claim_generation: 1,
                };
                let limit = if lane <= 2 { 200 } else { 100 };
                funding::set_work_item_limit(&pool, "org", "project", &item, limit).await?;
                funding::reserve_initial_attempt(&pool, &identity, 100).await?;
                let ticket = funding::reserve_next_call(&pool, &identity, 100, "provider", "model", "billing").await?;
                funding::settle_call(&pool, &ticket.ticket_id, 100).await?;
                candidates.push((identity, commit, tree, evidence, limit));
            }
            let command = || {
                let mut command = Command::new("/usr/bin/git");
                command.current_dir(&seed).env_clear()
                    .env("PATH", "/usr/bin:/bin").env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_ALLOW_PROTOCOL", "git")
                    .args(["-c", "core.hooksPath=/dev/null"]);
                command
            };
            let advertised = command().args(["ls-remote", &remote, target]).output()?;
            assert!(advertised.status.success(), "loopback probe failed: {}", String::from_utf8_lossy(&advertised.stderr));
            assert_eq!(String::from_utf8(advertised.stdout)?.trim_end(), format!("{base}\t{target}"));
            let barrier = tokio::sync::Barrier::new(candidates.len());
            let results = futures::future::join_all(candidates.iter().map(|(_, commit, _, _, _)| {
                let barrier = &barrier;
                let base = &base;
                let remote = &remote;
                let command = &command;
                async move {
                    barrier.wait().await;
                    deliver_protected_effect(command(), command(), command(), remote, target,
                        base, commit, false, || ready(true)).await
                }
            })).await;
            assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1, "{results:?}");
            let winner = git_output(&bare, &["rev-parse", target])?;
            let mut successors = Vec::new();
            for ((identity, commit, tree, evidence, limit), result) in candidates.iter().zip(results) {
                let moved = match result {
                    Ok(()) => {
                        assert_eq!(commit, &winner);
                        continue;
                    }
                    Err(PublishError::MovedParentAtDelivery { observed_parent }) => observed_parent,
                    other => panic!("expected typed moved-parent conflict: {other:?}"),
                };
                assert_eq!(moved, winner);
                let policy = FundingPolicy::from_json(&serde_json::to_vec(&json!({"entries":[{
                    "logicalTurnId":"race", "providerFundingScope":"billing", "provider":"provider", "model":"model",
                    "credentialScope":"user", "orgId":"org", "projectId":"project", "workItemId":identity.work_item_id,
                    "limitMicrousd":limit, "perCallMaxMicrousd":100,
                    "retryPolicy":{"generationCap":3,"reservationMicrousd":100,"retryDelayMs":0}
                }]}))?)?;
                let run = FundedRun {
                    logical_turn_id: "race", org_id: "org", project_id: "project",
                    work_item_id: &identity.work_item_id,
                };
                let auth = policy.authorize(run, "billing")?;
                let mut tx = pool.begin().await?;
                let outcome = archive::retire_moved_parent_attempt(&mut tx, archive::AttemptRetirement {
                    identity: identity.clone(), observed_parent: moved, provider_funding_scope: "billing".into(),
                    logical_turn_id: "race".into(), effect_history: json!({"candidateTree":tree,"commit":commit}),
                    boundary: archive::MovedParentBoundary::Deliver, now_ms: chrono::Utc::now().timestamp_millis(),
                }, &auth).await?;
                tx.commit().await?;
                let persisted: (String, Option<String>, String, Option<String>) = sqlx::query_as(
                    "SELECT p.status, p.lease_owner, a.outcome, a.terminal_reason
                     FROM factory_pending_starts p JOIN factory_work_item_attempt_archive a ON a.pending_start_id=p.id
                     WHERE p.id=$1::uuid"
                ).bind(&identity.pending_start_id).fetch_one(&pool).await?;
                if *limit == 200 {
                    let archive::RetirementOutcome::Queued { successor, .. } = outcome else {
                        panic!("funded loser did not queue: {outcome:?}");
                    };
                    assert_eq!(persisted, ("retry".into(), None, "retrying".into(), None));
                    assert_eq!(successor.work_item_generation, 2);
                    assert_eq!(successor.parent.as_deref(), Some(winner.as_str()));
                    let grant: i64 = sqlx::query_scalar(
                        "SELECT granted_microusd FROM factory_work_item_funding_reservations
                         WHERE pending_start_id=$1::uuid AND work_item_generation=2 AND status='reserved'"
                    ).bind(&identity.pending_start_id).fetch_one(&pool).await?;
                    assert_eq!(grant, 100);
                    successors.push((successor, evidence));
                } else {
                    assert!(matches!(outcome, archive::RetirementOutcome::Exhausted {
                        reason: archive::ExhaustionReason::BudgetExhausted,
                    }), "{outcome:?}");
                    assert_eq!(persisted, ("failed".into(), None, "exhausted-budget".into(), Some("budget-exhausted".into())));
                }
            }
            assert!(!successors.is_empty());
            assert_eq!(git_output(&bare, &["rev-parse", target])?, winner);
            let (successor, old_evidence) = &successors[0];
            git_output(&seed, &["reset", "--hard", &winner])?;
            let new_commit = candidate_commit(&seed, "funded-successor", "@1700000009 +0000")?;
            let new_tree = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
            assert_eq!(git_output(&seed, &["rev-parse", "HEAD^"])?, winner);
            let new_binding = race_binding(&remote, &winner, &new_tree, &successor.work_item_id, 2);
            assert!(verify_signed(old_evidence, new_binding).is_err());
            assert_eq!(git_output(&bare, &["rev-parse", target])?, winner);
            verify_signed(&receipt(new_binding), new_binding)?;
            deliver_protected_effect(command(), command(), command(), &remote, target, &winner,
                &new_commit, false, || ready(true)).await?;
            assert_eq!(git_output(&bare, &["rev-parse", target])?, new_commit);
            Ok(())
        }).await
    }

    #[tokio::test]
    async fn loopback_race_elects_one_winner_and_blocks_the_stale_candidate_until_new_evidence()
    -> Result<(), Box<dyn std::error::Error>> {
        let lab = tempfile::tempdir()?;
        let lab_path = lab.path();
        let seed = lab_path.join("seed");
        fs::create_dir(&seed)?;
        seed_race_repo(&seed)?;
        let expected_head = git_output(&seed, &["rev-parse", "HEAD"])?;
        let bare = lab_path.join("trusted-fixture.git");
        git_output(
            lab_path,
            &[
                "clone",
                "--bare",
                "--no-local",
                seed.to_str().ok_or("seed path is not UTF-8")?,
                bare.to_str().ok_or("bare path is not UTF-8")?,
            ],
        )?;
        let (_daemon, remote) = loopback_remote(lab_path, "trusted-fixture.git")?;

        // Two verified candidates, both built on the same expected head, with
        // distinct commits.
        let candidate_a = candidate_commit(&seed, "candidate-a", "@1700000000 +0000")?;
        let tree_a = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        git_output(&seed, &["reset", "-q", "--hard", &expected_head])?;
        let candidate_b = candidate_commit(&seed, "candidate-b", "@1700000001 +0000")?;
        let tree_b = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        assert_ne!(candidate_a, candidate_b);
        assert_ne!(tree_a, tree_b);

        let binding_a = race_binding(&remote, &expected_head, &tree_a, "artifact-a", 4);
        let binding_b = race_binding(&remote, &expected_head, &tree_b, "artifact-b", 4);
        let evidence_a = receipt(binding_a);
        let evidence_b = receipt(binding_b);
        // Both candidates verified against the same expected head before racing.
        assert!(verify_signed(&evidence_a, binding_a).is_ok());
        assert!(verify_signed(&evidence_b, binding_b).is_ok());

        async fn push_candidate<'a>(
            seed: &'a Path,
            remote: &'a str,
            commit: &'a str,
            target: &'a str,
            parent: &'a str,
        ) -> Result<(), PublishError> {
            push_verified(
                async_git_command(seed),
                async_git_command(seed),
                remote,
                commit,
                target,
                parent,
                None,
                None,
                || async { true },
            )
            .await
        }

        fn async_git_command(directory: &Path) -> Command {
            let mut command = Command::new("/usr/bin/timeout");
            command
                .args(["--kill-after=5s", "120s", "/usr/bin/git"])
                .current_dir(directory)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_NO_REPLACE_OBJECTS", "1")
                .env("GIT_ATTR_NOSYSTEM", "1")
                .env("GIT_ALLOW_PROTOCOL", "git")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "submodule.recurse=false",
                    "-c",
                    "http.followRedirects=false",
                    "-c",
                    "http.lowSpeedLimit=1024",
                    "-c",
                    "http.lowSpeedTime=30",
                ]);
            command
        }

        let target = "refs/heads/scarlett/loopback-race";
        assert!(git_output(&seed, &["ls-remote", &remote, target])?.is_empty());

        // Exactly one candidate wins the race for the empty target.
        push_candidate(&seed, &remote, &candidate_a, target, &expected_head)
            .await
            .expect("first candidate publishes");
        assert_eq!(
            git_output(&seed, &["ls-remote", &remote, target])?,
            format!("{candidate_a}\t{target}")
        );

        // The losing candidate's verified push is blocked as stale; the winner's
        // head must not move.
        let stale = push_candidate(&seed, &remote, &candidate_b, target, &expected_head)
            .await
            .expect_err("the losing candidate must be blocked");
        assert_eq!(stale, PublishError::TargetOccupied);
        assert_eq!(
            git_output(&seed, &["ls-remote", &remote, target])?,
            format!("{candidate_a}\t{target}")
        );

        // The stale evidence cannot be replayed after the generation advanced.
        let replayed_binding = ReceiptBinding {
            generation: 5,
            ..binding_b
        };
        assert!(verify_signed(&evidence_b, replayed_binding).is_err());

        // The loser's work is rematerialized on top of the winner, preserving A:
        // a new commit whose Git parent is the winner's commit, with a new tree.
        git_output(&seed, &["reset", "-q", "--hard", &candidate_a])?;
        let rebased = candidate_commit(&seed, "candidate-b-rebased", "@1700000002 +0000")?;
        let tree_rebased = git_output(&seed, &["rev-parse", "HEAD^{tree}"])?;
        assert_eq!(git_output(&seed, &["rev-parse", "HEAD^"])?, candidate_a);
        assert_ne!(tree_rebased, tree_b);
        assert_ne!(tree_rebased, tree_a);
        assert_eq!(
            git_output(&bare, &["rev-parse", target])?,
            candidate_a,
            "rematerializing the loser must preserve the winner"
        );

        // The previous receipt binds the old tree and base; it cannot approve
        // the rematerialized candidate.
        let stale_binding = race_binding(&remote, &candidate_a, &tree_rebased, "artifact-b", 5);
        assert!(verify_signed(&evidence_b, stale_binding).is_err());

        // Fresh evidence for the new tree and base verifies, and the retry
        // publishes only on a fresh allowed ref, never over the winner.
        let fresh_binding = race_binding(
            &remote,
            &candidate_a,
            &tree_rebased,
            "artifact-b-rebased",
            5,
        );
        let fresh_evidence = receipt(fresh_binding);
        assert!(verify_signed(&fresh_evidence, fresh_binding).is_ok());
        let retry_target = "refs/heads/scarlett/loopback-race-2";
        assert!(git_output(&seed, &["ls-remote", &remote, retry_target])?.is_empty());
        push_candidate(&seed, &remote, &rebased, retry_target, &candidate_a)
            .await
            .expect("freshly verified candidate publishes");
        assert_eq!(
            git_output(&seed, &["ls-remote", &remote, retry_target])?,
            format!("{rebased}\t{retry_target}")
        );
        assert_eq!(git_output(&bare, &["rev-parse", target])?, candidate_a);
        assert_eq!(git_output(&bare, &["rev-parse", retry_target])?, rebased);
        // Actual Git history: the published rematerialized commit's parent is
        // the winner, whose own parent is still the expected head.
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{retry_target}^")])?,
            candidate_a
        );
        assert_eq!(
            git_output(&bare, &["show", &format!("{retry_target}:value.txt")])?,
            "candidate-b-rebased"
        );
        assert_eq!(
            git_output(&bare, &["rev-parse", &format!("{target}^")])?,
            expected_head
        );
        Ok(())
    }

    fn git_output(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let output = Command::new("git")
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn seed_race_repo(seed: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let run = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let status = Command::new("git").current_dir(seed).args(args).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("git {} failed", args.join(" ")).into())
            }
        };
        run(&["init", "-q", "."])?;
        run(&["config", "user.name", "Race Fixture"])?;
        run(&["config", "user.email", "race@example.invalid"])?;
        fs::write(seed.join("value.txt"), "pinned\n")?;
        run(&["add", "value.txt"])?;
        run(&["commit", "-qm", "race seed"])?;
        Ok(())
    }
}
