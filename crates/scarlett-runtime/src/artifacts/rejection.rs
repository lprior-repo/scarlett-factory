use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

const HISTORY_DIR: &str = "verification-rejections";
const MAX_RECORDS: usize = 4096;
const MAX_RECORD_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectionCategory {
    Verification,
    Receipt,
}

impl RejectionCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verification => "verification",
            Self::Receipt => "receipt",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectionCode {
    #[serde(rename = "invalid_manifest")]
    InvalidManifest,
    #[serde(rename = "manifest_policy")]
    ManifestPolicy,
    #[serde(rename = "required_test_missing")]
    RequiredTestMissing,
    #[serde(rename = "required_test_ignored")]
    RequiredTestIgnored,
    #[serde(rename = "required_test_failed")]
    RequiredTestFailed,
    #[serde(rename = "required_test_duplicate")]
    RequiredTestDuplicate,
    #[serde(rename = "holdout_failed")]
    HoldoutFailed,
    #[serde(rename = "verification_failed")]
    VerificationFailed,
    #[serde(rename = "formatting_failed")]
    FormattingFailed,
    #[serde(rename = "tests_filtered")]
    TestsFiltered,
    #[serde(rename = "tests_empty")]
    TestsEmpty,
    #[serde(rename = "tests_ignored")]
    TestsIgnored,
    #[serde(rename = "compile_only")]
    CompileOnly,
    #[serde(rename = "review_incomplete_unavailable")]
    ReviewUnavailable,
    #[serde(rename = "review_incomplete_timeout")]
    ReviewTimeout,
    #[serde(rename = "review_incomplete_malformed")]
    ReviewMalformed,
    #[serde(rename = "separate_policy_review")]
    SeparatePolicyReview,
    #[serde(rename = "policy_comparison_failed")]
    PolicyComparisonFailed,
    #[serde(rename = "invalid_receipt")]
    InvalidReceipt,
    #[serde(rename = "missing_binding")]
    MissingBinding,
    #[serde(rename = "invalid_signature")]
    InvalidSignature,
    #[serde(rename = "key_unavailable")]
    KeyUnavailable,
    #[serde(rename = "policy")]
    Policy,
    #[serde(rename = "tree")]
    Tree,
    #[serde(rename = "authority")]
    Authority,
    #[serde(rename = "author_mismatch")]
    AuthorMismatch,
    #[serde(rename = "author_reviewer_conflict")]
    AuthorReviewerConflict,
    #[serde(rename = "stale")]
    Stale,
    #[serde(rename = "expiry")]
    Expiry,
    #[serde(rename = "identity_mismatch")]
    IdentityMismatch,
    #[serde(rename = "mismatch")]
    Mismatch,
    #[serde(rename = "receipt_issue_failed")]
    ReceiptIssueFailed,
}

#[derive(Clone, Copy)]
pub enum CargoVerificationCommand {
    UnfilteredTest,
    FilteredTest,
    Check,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedTestPolicy {
    pub policy: String,
    pub package: String,
    pub required_tests: Vec<String>,
}

impl TrustedTestPolicy {
    pub fn parse(contents: &str, package: &str) -> Result<Self, RejectionCode> {
        let policy: Self =
            serde_json::from_str(contents).map_err(|_| RejectionCode::InvalidManifest)?;
        if policy.policy.trim().is_empty() || policy.package.trim().is_empty() {
            return Err(RejectionCode::InvalidManifest);
        }
        validate_required_tests(&policy.required_tests)?;
        if policy.policy != "scarlett-cargo-v1" || policy.package != package {
            return Err(RejectionCode::ManifestPolicy);
        }
        Ok(policy)
    }
}

pub fn validate_required_tests(tests: &[String]) -> Result<(), RejectionCode> {
    if tests.len() > 32
        || tests
            .iter()
            .any(|name| name.is_empty() || name.len() > 128 || name.contains([',', '\n']))
    {
        return Err(RejectionCode::InvalidManifest);
    }
    if tests
        .iter()
        .enumerate()
        .any(|(index, name)| tests[..index].contains(name))
    {
        return Err(RejectionCode::RequiredTestDuplicate);
    }
    Ok(())
}

pub fn check_required_tests(stdout: &str, required: &[String]) -> Result<(), RejectionCode> {
    for name in required {
        let prefix = format!("test {name} ... ");
        let mut passed = 0usize;
        let mut ignored = false;
        let mut failed = false;
        for line in stdout.lines() {
            let Some(rest) = line.trim_start().strip_prefix(&prefix).map(str::trim_end) else {
                continue;
            };
            match rest {
                "ok" => passed += 1,
                "FAILED" => failed = true,
                "ignored" => ignored = true,
                _ if rest.starts_with("ignored,") => ignored = true,
                _ => {}
            }
        }
        if failed {
            return Err(RejectionCode::RequiredTestFailed);
        }
        if ignored {
            return Err(RejectionCode::RequiredTestIgnored);
        }
        match passed {
            0 => return Err(RejectionCode::RequiredTestMissing),
            1 => {}
            _ => return Err(RejectionCode::RequiredTestDuplicate),
        }
    }
    Ok(())
}

impl CargoVerificationCommand {
    pub fn count_with_required(
        self,
        stdout: &str,
        required: &[String],
    ) -> Result<u64, RejectionCode> {
        let result = self.count(stdout);
        match result {
            Err(RejectionCode::TestsIgnored)
                if check_required_tests(stdout, required)
                    == Err(RejectionCode::RequiredTestIgnored) =>
            {
                Err(RejectionCode::RequiredTestIgnored)
            }
            Ok(count) => check_required_tests(stdout, required).map(|()| count),
            _ => result,
        }
    }

    pub fn count(self, stdout: &str) -> Result<u64, RejectionCode> {
        match self {
            Self::UnfilteredTest => scarlett_core::verification::test_evidence(stdout)
                .map_err(RejectionCode::from_test_evidence),
            Self::FilteredTest => Err(RejectionCode::TestsFiltered),
            Self::Check => Err(RejectionCode::CompileOnly),
        }
    }
}

impl RejectionCode {
    pub fn controller_action(self) -> Option<scarlett_core::controller_action::ControllerAction> {
        match self {
            Self::RequiredTestFailed | Self::HoldoutFailed => Some(scarlett_core::controller_action::ControllerAction::RepairClause),
            _ => None,
        }
    }

    pub fn from_test_evidence(error: scarlett_core::verification::TestEvidenceError) -> Self {
        use scarlett_core::verification::TestEvidenceError;
        match error {
            TestEvidenceError::Filtered => Self::TestsFiltered,
            TestEvidenceError::Empty => Self::TestsEmpty,
            TestEvidenceError::Ignored => Self::TestsIgnored,
            TestEvidenceError::Invalid => Self::VerificationFailed,
        }
    }

    pub fn category(self) -> RejectionCategory {
        match self {
            Self::InvalidManifest
            | Self::ManifestPolicy
            | Self::RequiredTestMissing
            | Self::RequiredTestIgnored
            | Self::RequiredTestFailed
            | Self::RequiredTestDuplicate
            | Self::HoldoutFailed
            | Self::VerificationFailed
            | Self::FormattingFailed
            | Self::TestsFiltered
            | Self::TestsEmpty
            | Self::TestsIgnored
            | Self::CompileOnly
            | Self::ReviewUnavailable
            | Self::ReviewTimeout
            | Self::ReviewMalformed
            | Self::SeparatePolicyReview
            | Self::PolicyComparisonFailed => RejectionCategory::Verification,
            Self::InvalidReceipt
            | Self::MissingBinding
            | Self::InvalidSignature
            | Self::KeyUnavailable
            | Self::Policy
            | Self::Tree
            | Self::Authority
            | Self::AuthorMismatch
            | Self::AuthorReviewerConflict
            | Self::Stale
            | Self::Expiry
            | Self::IdentityMismatch
            | Self::Mismatch
            | Self::ReceiptIssueFailed => RejectionCategory::Receipt,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidManifest => "invalid_manifest",
            Self::ManifestPolicy => "manifest_policy",
            Self::RequiredTestMissing => "required_test_missing",
            Self::RequiredTestIgnored => "required_test_ignored",
            Self::RequiredTestFailed => "required_test_failed",
            Self::RequiredTestDuplicate => "required_test_duplicate",
            Self::HoldoutFailed => "holdout_failed",
            Self::VerificationFailed => "verification_failed",
            Self::FormattingFailed => "formatting_failed",
            Self::TestsFiltered => "tests_filtered",
            Self::TestsEmpty => "tests_empty",
            Self::TestsIgnored => "tests_ignored",
            Self::CompileOnly => "compile_only",
            Self::ReviewUnavailable => "review_incomplete_unavailable",
            Self::ReviewTimeout => "review_incomplete_timeout",
            Self::ReviewMalformed => "review_incomplete_malformed",
            Self::SeparatePolicyReview => "separate_policy_review",
            Self::PolicyComparisonFailed => "policy_comparison_failed",
            Self::InvalidReceipt => "invalid_receipt",
            Self::MissingBinding => "missing_binding",
            Self::InvalidSignature => "invalid_signature",
            Self::KeyUnavailable => "key_unavailable",
            Self::Policy => "policy",
            Self::Tree => "tree",
            Self::Authority => "authority",
            Self::AuthorMismatch => "author_mismatch",
            Self::AuthorReviewerConflict => "author_reviewer_conflict",
            Self::Stale => "stale",
            Self::Expiry => "expiry",
            Self::IdentityMismatch => "identity_mismatch",
            Self::Mismatch => "mismatch",
            Self::ReceiptIssueFailed => "receipt_issue_failed",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Some(match code {
            "invalid_manifest" => Self::InvalidManifest,
            "manifest_policy" => Self::ManifestPolicy,
            "required_test_missing" => Self::RequiredTestMissing,
            "required_test_ignored" => Self::RequiredTestIgnored,
            "required_test_failed" => Self::RequiredTestFailed,
            "required_test_duplicate" => Self::RequiredTestDuplicate,
            "holdout_failed" => Self::HoldoutFailed,
            "verification_failed" => Self::VerificationFailed,
            "formatting_failed" => Self::FormattingFailed,
            "tests_filtered" => Self::TestsFiltered,
            "tests_empty" => Self::TestsEmpty,
            "tests_ignored" => Self::TestsIgnored,
            "compile_only" => Self::CompileOnly,
            "review_incomplete_unavailable" => Self::ReviewUnavailable,
            "review_incomplete_timeout" => Self::ReviewTimeout,
            "review_incomplete_malformed" => Self::ReviewMalformed,
            "separate_policy_review" => Self::SeparatePolicyReview,
            "policy_comparison_failed" => Self::PolicyComparisonFailed,
            "invalid_receipt" => Self::InvalidReceipt,
            "missing_binding" => Self::MissingBinding,
            "invalid_signature" => Self::InvalidSignature,
            "key_unavailable" => Self::KeyUnavailable,
            "policy" => Self::Policy,
            "tree" => Self::Tree,
            "authority" => Self::Authority,
            "author_mismatch" => Self::AuthorMismatch,
            "author_reviewer_conflict" => Self::AuthorReviewerConflict,
            "stale" => Self::Stale,
            "expiry" => Self::Expiry,
            "identity_mismatch" => Self::IdentityMismatch,
            "mismatch" => Self::Mismatch,
            "receipt_issue_failed" => Self::ReceiptIssueFailed,
            _ => return None,
        })
    }

    pub fn safe_message(self) -> &'static str {
        match self {
            Self::InvalidManifest => "Verification manifest is invalid",
            Self::ManifestPolicy => "Verification manifest does not satisfy trusted policy",
            Self::RequiredTestMissing => "A required verification test did not pass",
            Self::RequiredTestIgnored => "A required verification test was ignored",
            Self::RequiredTestFailed => "A required verification test failed",
            Self::RequiredTestDuplicate => {
                "A required verification test produced ambiguous evidence"
            }
            Self::HoldoutFailed => "A hidden test shows that a requirement is not met",
            Self::VerificationFailed => "Independent verification failed",
            Self::FormattingFailed => "Verification formatting check failed",
            Self::TestsFiltered => "Verification tests were filtered",
            Self::TestsEmpty => "No verification tests ran",
            Self::TestsIgnored => "Verification tests were ignored",
            Self::CompileOnly => "Compilation alone does not satisfy verification",
            Self::ReviewUnavailable => "Independent review incomplete: reviewer unavailable",
            Self::ReviewTimeout => "Independent review incomplete: reviewer timed out",
            Self::ReviewMalformed => "Independent review incomplete: malformed reviewer output",
            Self::SeparatePolicyReview => {
                "Protected verification files require separate policy review"
            }
            Self::PolicyComparisonFailed => "Could not compare protected verification files",
            Self::InvalidReceipt => "Verification receipt is invalid",
            Self::MissingBinding => "Verification receipt is missing a required binding",
            Self::InvalidSignature => "Independent receipt signature is invalid",
            Self::KeyUnavailable => "Independent receipt signing key is unavailable",
            Self::Policy => "Verification receipt policy is not accepted",
            Self::Tree => "Verification receipt tree does not match the candidate",
            Self::Authority => "Verification receipt authority does not match the candidate",
            Self::AuthorMismatch => {
                "Verification receipt author does not match the candidate worker"
            }
            Self::AuthorReviewerConflict => "Verification receipt author and reviewer must differ",
            Self::Stale => "Verification receipt is stale",
            Self::Expiry => "Verification receipt is outside its validity window",
            Self::IdentityMismatch => "Verification receipt identity does not match the candidate",
            Self::Mismatch => "Verification receipt does not match the candidate",
            Self::ReceiptIssueFailed => "Independent receipt could not be issued",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerificationRejection {
    code: RejectionCode,
}

impl VerificationRejection {
    pub fn new(code: RejectionCode) -> Self {
        Self { code }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        RejectionCode::parse(code).map(Self::new)
    }

    pub fn category(self) -> RejectionCategory {
        self.code.category()
    }

    pub fn code(self) -> &'static str {
        self.code.as_str()
    }

    pub fn message(self) -> &'static str {
        self.code.safe_message()
    }

    pub async fn record_review_incomplete(self, pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_verification_rejections (id, category, code, message, created_at)
             VALUES ($1::text::uuid, $2, $3, $4, clock_timestamp())",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(self.category().as_str())
        .bind(self.code())
        .bind(self.message())
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn record_pg(
        self,
        pool: &PgPool,
        context: RejectionContext<'_>,
    ) -> Result<(), RejectionPersistenceError> {
        self.record_pg_in(&mut *pool.acquire().await?, context)
            .await
    }

    pub async fn record_pg_in(
        self,
        connection: &mut sqlx::PgConnection,
        context: RejectionContext<'_>,
    ) -> Result<(), RejectionPersistenceError> {
        if Uuid::parse_str(context.task_id).is_err()
            || !valid_bounded_text(context.worker_id, 256)
            || !valid_tree(context.tree)
            || context.generation == 0
        {
            return Err(RejectionPersistenceError::InvalidContext);
        }
        let generation = i64::try_from(context.generation)
            .map_err(|_| RejectionPersistenceError::GenerationOutOfRange)?;
        sqlx::query(
            "INSERT INTO factory_verification_rejections
             (id, category, code, message, task_id, generation, worker_id, tree, created_at)
             VALUES ($1::text::uuid, $2, $3, $4, $5::uuid, $6, $7, $8, clock_timestamp())",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(self.category().as_str())
        .bind(self.code())
        .bind(self.message())
        .bind(context.task_id)
        .bind(generation)
        .bind(context.worker_id)
        .bind(context.tree)
        .execute(&mut *connection)
        .await?;
        Ok(())
    }
}

fn valid_bounded_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
}

fn valid_tree(tree: &str) -> bool {
    matches!(tree.len(), 40 | 64)
        && tree
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RejectionContext<'a> {
    pub task_id: &'a str,
    pub generation: u64,
    pub worker_id: &'a str,
    pub tree: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum RejectionPersistenceError {
    #[error("verification rejection context is invalid")]
    InvalidContext,
    #[error("verification rejection generation is out of range")]
    GenerationOutOfRange,
    #[error("verification rejection could not be persisted")]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectionRecord {
    id: String,
    created_at_ms: i64,
    category: RejectionCategory,
    code: RejectionCode,
    message: String,
}

impl RejectionRecord {
    pub fn category(&self) -> RejectionCategory {
        self.category
    }

    pub fn code(&self) -> &'static str {
        self.code.as_str()
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

pub struct RejectionHistory {
    root: PathBuf,
}

impl RejectionHistory {
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = root.join(HISTORY_DIR);
        fs::create_dir_all(&root)?;
        set_private_permissions(&root, 0o700)?;
        Ok(Self {
            root: fs::canonicalize(root)?,
        })
    }

    pub fn record(&self, rejection: VerificationRejection) -> io::Result<RejectionRecord> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(".lock"))?;
        lock.lock()?;
        if self.record_count()? >= MAX_RECORDS {
            return Err(io::Error::other("verification rejection history is full"));
        }
        let record = RejectionRecord {
            id: Uuid::new_v4().to_string(),
            created_at_ms: chrono::Utc::now().timestamp_millis(),
            category: rejection.category(),
            code: rejection.code,
            message: rejection.message().to_owned(),
        };
        let bytes = serde_json::to_vec(&record)
            .map_err(|_| io::Error::other("verification rejection encoding failed"))?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(io::Error::other(
                "verification rejection record exceeds its limit",
            ));
        }
        let destination = self.root.join(format!("{}.json", record.id));
        let temporary = self.root.join(format!(".{}.tmp", record.id));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        set_private_permissions(&temporary, 0o600)?;
        fs::hard_link(&temporary, &destination)?;
        fs::remove_file(temporary)?;
        Ok(record)
    }

    pub fn records(&self) -> io::Result<Vec<RejectionRecord>> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(".lock"))?;
        lock.lock_shared()?;
        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "json")
            {
                paths.push(entry.path());
                if paths.len() > MAX_RECORDS {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "verification rejection history exceeds its limit",
                    ));
                }
            }
        }
        let mut records = paths
            .into_iter()
            .map(read_record)
            .collect::<io::Result<Vec<_>>>()?;
        records.sort_by_key(|record| record.created_at_ms);
        Ok(records)
    }

    fn record_count(&self) -> io::Result<usize> {
        let mut count = 0;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "json")
            {
                count += 1;
                if count > MAX_RECORDS {
                    return Err(io::Error::other(
                        "verification rejection history exceeds its limit",
                    ));
                }
            }
        }
        Ok(count)
    }
}

fn set_private_permissions(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn read_record(path: PathBuf) -> io::Result<RejectionRecord> {
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_RECORD_BYTES as u64
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid verification rejection record",
        ));
    }
    let mut bytes = Vec::new();
    File::open(&path)?
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "verification rejection record exceeds its limit",
        ));
    }
    let record: RejectionRecord = serde_json::from_slice(&bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid verification rejection record",
        )
    })?;
    if Uuid::parse_str(&record.id).is_err()
        || path.file_stem().and_then(|stem| stem.to_str()) != Some(record.id.as_str())
        || record.message != record.code.safe_message()
        || record.category != record.code.category()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "verification rejection record failed validation",
        ));
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::{RejectionCategory, RejectionCode, RejectionHistory, VerificationRejection};
    use std::fs;
    use std::io;

    #[test]
    fn stable_codes_round_trip_with_separate_categories_and_safe_messages() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let history = RejectionHistory::open(directory.path())?;
        let metadata = fs::metadata(&history.root)?;
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        let receipt = VerificationRejection::new(RejectionCode::AuthorReviewerConflict);
        let verification = VerificationRejection::new(RejectionCode::RequiredTestMissing);
        assert_eq!(receipt.category(), RejectionCategory::Receipt);
        assert_eq!(receipt.code(), "author_reviewer_conflict");
        assert_eq!(verification.category(), RejectionCategory::Verification);
        assert_eq!(verification.code(), "required_test_missing");
        let written = history.record(receipt)?;
        let manifest = history.record(verification)?;
        assert_eq!(
            written.message(),
            "Verification receipt author and reviewer must differ"
        );
        let stored_path = history.root.join(format!("{}.json", written.id));
        assert_eq!(
            fs::metadata(stored_path)?.permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(manifest.category(), RejectionCategory::Verification);
        assert_eq!(manifest.code(), "required_test_missing");
        let records = history.records()?;
        assert_eq!(records.len(), 2);
        assert!(records.contains(&written));
        assert!(records.contains(&manifest));
        Ok(())
    }

    #[test]
    fn code_parser_rejects_unknown_values_and_preserves_categories() {
        assert_eq!(
            VerificationRejection::from_code("invalid_signature").map(|item| item.category()),
            Some(RejectionCategory::Receipt)
        );
        assert_eq!(
            VerificationRejection::from_code("manifest_policy").map(|item| item.category()),
            Some(RejectionCategory::Verification)
        );
        assert!(VerificationRejection::from_code("not-a-code").is_none());
    }

    #[test]
    fn tampered_local_record_is_rejected() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let history = RejectionHistory::open(directory.path())?;
        let record = history.record(VerificationRejection::new(RejectionCode::InvalidManifest))?;
        std::fs::write(
            history.root.join(format!("{}.json", record.id)),
            br#"{"id":"x","category":"receipt","code":"invalid_manifest","message":"raw diagnostic"}"#,
        )?;
        assert_eq!(
            history.records().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }
}
