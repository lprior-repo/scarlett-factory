use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::artifacts::ArtifactStore;
use crate::artifacts::access::{ArtifactAccessScope, AuthorizedAccess, TrustedCallerScope};
use crate::artifacts::rejection::{
    RejectionCode, RejectionContext, TrustedTestPolicy, VerificationRejection,
};
use crate::flow::store::effect_receipt::Effect;
use crate::pg::factory_attempt_archive::MovedParentBoundary;
use crate::run_start::session::RunBinding;
use crate::sandbox::{AllowedRoots, FetchCancellation, Toolchain};
use crate::turn::controller_chat::CancelFlag;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgExecutor, PgPool};
use tempfile::TempDir;

pub mod candidate;
pub mod commit_message;
pub mod exchange;
pub mod lookup;
pub mod patch_format;
mod publication;
#[cfg(target_os = "linux")]
pub(crate) mod outcome_snapshot;
mod source_overlay;
pub use publication::PublishError;

const MAP_ENV: &str = "SCARLETT_LOCAL_REPOSITORY_MAP";
pub const BUILD_SKILL: &str = "factory-build";
pub const REPOSITORY_OPTIONAL_SKILLS: [&str; 2] = ["factory-plan", "factory-triage"];

pub async fn check_build_repository(
    org: &str,
    project: &str,
    repository: Option<&str>,
) -> Result<(), String> {
    let org = org.to_owned();
    let project = project.to_owned();
    let repository = repository.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        for key in ["SCARLETT_SANDBOX_WORKTREE", "SCARLETT_SANDBOX_TEMP"] {
            let path =
                std::env::var(key).map_err(|_| format!("Set {key} to a sandbox directory"))?;
            if path.is_empty() || !Path::new(&path).is_dir() {
                return Err(format!("Set {key} to an existing sandbox directory"));
            }
        }
        let path = std::env::var_os(MAP_ENV)
            .ok_or_else(|| format!("Set {MAP_ENV} to the trusted local repository map"))?;
        let check = || {
            let mapping = load_mapping(PathBuf::from(path), &org, &project, repository.as_deref())?;
            if followed_branch(&mapping)?.is_none() {
                validate_revision(&mapping.revision)?;
            }
            validate_mapping_source(&mapping)?;
            if mapping
                .mirror_path
                .as_deref()
                .is_some_and(|path| !path.is_dir())
            {
                return Err("trusted local repository mirror directory is unavailable".to_owned());
            }
            Ok(())
        };
        check().map_err(|error| format!("Check {MAP_ENV}: {error}"))
    })
    .await
    .map_err(|error| format!("Repository setup check failed: {error}"))?
    .map_err(|error| format!("Cannot start factory-build without repository setup. {error}."))
}
const GIT_ENV: &str = "SCARLETT_GIT";
const GIT_CA_ENV: &str = "SCARLETT_GIT_CA_FILE";
const RELEASE_AUTHORIZATIONS_ENV: &str = "SCARLETT_RELEASE_AUTHORIZATIONS";
const RELEASE_PUBLIC_KEY_ENV: &str = "SCARLETT_RELEASE_PUBLIC_KEY";
const RELEASE_OWNER_ID_ENV: &str = "SCARLETT_RELEASE_OWNER_ID";
const VERIFIED_RECEIPTS_ENV: &str = "SCARLETT_VERIFIED_RECEIPTS";

pub struct ProtectedIntegrationAuthorization {
    pub(crate) tree: String,
    pub(crate) candidate_branch: String,
    pub(crate) target: String,
    pub(crate) repository: String,
    pub(crate) expected_head: String,
    pub(crate) message: String,
    pub(crate) author_id: String,
    pub(crate) approver_id: String,
    pub(crate) effect_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatchError {
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Failed(String),
}

impl From<String> for PatchError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for PatchError {
    fn from(error: &str) -> Self {
        Self::Failed(error.to_owned())
    }
}

#[derive(Clone)]
pub struct PublicationLease {
    pub task_id: String,
    pub generation: u64,
    pub worker_id: String,
    pub worker_principal: String,
    pub pool: PgPool,
}

pub struct SealedPublication {
    pub effect: Effect,
    pub tree: String,
    pub parent: String,
    pub protected_effect_id: Option<String>,
    pub verifier_enrollment: uuid::Uuid,
    pub trial_verification: Option<serde_json::Value>,
    pub objects: Vec<u8>,
}

pub struct Checkout {
    grant: Option<crate::pg::fleet::scheduler::Grant>,
    pub roots: AllowedRoots,
    workspace: TempDir,
    observed_parent: String,
    mapping: Mapping,
    applied_tree: Option<String>,
    applied_artifact: Option<String>,
    artifact_store: Option<ArtifactStore>,
    artifact_access: AuthorizedAccess,
    publication_lease: Option<PublicationLease>,
    receipt_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    org_id: String,
    factory_project_id: String,
    #[serde(default)]
    project_repository_id: Option<String>,
    mirror_path: Option<PathBuf>,
    remote_url: Option<String>,
    publish_branch: Option<String>,
    token_env: Option<String>,
    revision: String,
    #[serde(default)]
    toolchain: Option<RepositoryToolchain>,
    #[serde(default)]
    unattended: bool,
    #[serde(skip)]
    base_branch: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReviewChange {
    pub base: String,
    pub head: String,
    pub diff: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepositoryToolchain {
    cargo: PathBuf,
    rustc: PathBuf,
    version: String,
}

struct GitAuth {
    key: String,
    header: String,
}

impl ProtectedIntegrationAuthorization {
    pub fn approver_id(&self) -> &str {
        &self.approver_id
    }

    pub fn effect_id(&self) -> &str {
        &self.effect_id
    }

    pub fn expected_head(&self) -> &str {
        &self.expected_head
    }
}

pub fn require_unchanged_verification_policy(
    command: &mut Command,
    base: &str,
    tree: &str,
) -> Result<(), RejectionCode> {
    validate_revision(base).map_err(|_| RejectionCode::PolicyComparisonFailed)?;
    validate_revision(tree).map_err(|_| RejectionCode::PolicyComparisonFailed)?;
    let status = command
        .args([
            "diff",
            "--quiet",
            "--no-ext-diff",
            "--no-renames",
            base,
            tree,
            "--",
        ])
        .args([
            ":(glob)**/tests/**",
            ":(glob)**/Cargo.toml",
            ":(glob)**/Cargo.lock",
            ":(glob)**/.scarlett-verification-policy.json",
            ":(glob)**/goals/**",
            ":(glob)**/budgets/**",
            ":(glob)**/ledger/**",
            ":(glob)**/gates/**",
            ":(glob)**/holdouts/**",
            ":(glob)**/event-log/**",
            ":(glob)**/merge-rules/**",
            ":(glob)**/authority/**",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| RejectionCode::PolicyComparisonFailed)?;
    match status.code() {
        Some(0) => Ok(()),
        Some(1) => Err(RejectionCode::SeparatePolicyReview),
        _ => Err(RejectionCode::PolicyComparisonFailed),
    }
}

impl Checkout {
    pub fn remote_url(&self) -> Option<&str> {
        self.mapping.remote_url.as_deref()
    }

    pub fn publish_branch(&self) -> Option<&str> {
        self.mapping.publish_branch.as_deref()
    }

    pub fn base_branch(&self) -> Option<&str> {
        self.mapping.base_branch.as_deref()
    }

    pub fn unattended(&self) -> bool {
        self.mapping.unattended
    }

    pub fn remote_token(&self) -> Result<Option<String>, String> {
        remote_token(&self.mapping)
    }

    pub async fn review_change(&self, target_branch: Option<&str>) -> Result<ReviewChange, String> {
        let head = &self.observed_parent;
        let base = match target_branch {
            None => {
                let git = Git::new(self.workspace.path(), &self.roots.worktree)?;
                git.local(&["rev-parse", "--verify", &format!("{head}^1^{{commit}}")])?
            }
            Some(branch) => self.target_branch_base(branch).await?,
        };
        let git = Git::new(self.workspace.path(), &self.roots.worktree)?;
        let diff = git.review_diff(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            &base,
            head,
            "--",
        ])?;
        Ok(ReviewChange {
            base,
            head: head.clone(),
            diff,
            truncated: false,
        })
    }

    /// Resolves the merge base between an untrusted merge-request target branch
    /// and the checked-out head. The target ref is fetched into the trusted
    /// mirror under a temporary namespaced ref so it never changes what the
    /// agent's checkout publishes.
    async fn target_branch_base(&self, branch: &str) -> Result<String, String> {
        validate_branch_name(branch)?;
        let mapping = self.mapping.clone();
        let scratch = self.roots.temp.clone();
        let head = self.observed_parent.clone();
        let branch = branch.to_owned();
        tokio::task::spawn_blocking(move || {
            target_branch_base_blocking(&mapping, &scratch, &head, &branch)
        })
        .await
        .map_err(|error| format!("repository checkout worker failed: {error}"))?
    }
    pub fn review_file_at(&self, revision: &str, path: &str) -> Result<String, String> {
        validate_revision(revision)?;
        let git = Git::new(self.workspace.path(), &self.roots.worktree)?;
        let object = format!("{revision}:{path}");
        let size = git.local(&["cat-file", "-s", &object])?;
        if size
            .parse::<usize>()
            .map_or(true, |size| size > 1024 * 1024)
        {
            return Err("review file exceeds 1 MiB".into());
        }
        git.local(&["cat-file", "blob", &object])
    }

    pub fn review_snapshot(roots: &AllowedRoots, head: &str) -> Result<TempDir, String> {
        validate_revision(head)?;
        let snapshot = tempfile::tempdir_in(&roots.temp).map_err(|error| error.to_string())?;
        let git = Git::new(snapshot.path(), &roots.worktree)?;
        let index = snapshot.path().join("index");
        let git = Git {
            index: Some(index),
            ..git
        };
        let worktree = snapshot.path().join("head");
        fs::create_dir(&worktree).map_err(|error| error.to_string())?;
        let prefix = format!("{}/", worktree.to_str().ok_or("review path is not UTF-8")?);
        git.local(&["read-tree", head])?;
        git.local(&["checkout-index", "--all", "--prefix", &prefix])?;
        Ok(snapshot)
    }

    pub fn toolchain(&self) -> Option<Toolchain> {
        self.mapping.toolchain.as_ref().map(|toolchain| Toolchain {
            cargo: toolchain.cargo.clone(),
            rustc: toolchain.rustc.clone(),
        })
    }

    fn toolchain_version(&self) -> Option<String> {
        match &self.mapping.toolchain {
            Some(toolchain) => Some(toolchain.version.clone()),
            None => std::env::var("SCARLETT_VERIFIED_TOOLCHAIN").ok(),
        }
        .filter(|value| !value.trim().is_empty())
    }

    pub fn repository_id(&self) -> Option<&str> {
        self.mapping.project_repository_id.as_deref()
    }

    pub fn applied_tree(&self) -> Option<&str> {
        self.applied_tree.as_deref()
    }

    pub fn artifact_id(&self) -> Option<&str> {
        self.applied_artifact.as_deref()
    }

    pub fn publication_lease(&self) -> Option<&PublicationLease> {
        self.publication_lease.as_ref()
    }

    pub fn required_verification_tests(&self, package: &str) -> Result<Vec<String>, RejectionCode> {
        let git = Git::new(self.workspace.path(), &self.roots.worktree)
            .map_err(|_| RejectionCode::PolicyComparisonFailed)?;
        let policy_path = ".scarlett-verification-policy.json";
        let base = &self.mapping.revision;
        let entry = git
            .local(&["ls-tree", "--name-only", base, "--", policy_path])
            .map_err(|_| RejectionCode::PolicyComparisonFailed)?;
        if entry.is_empty() {
            return Ok(Vec::new());
        }
        if entry != policy_path {
            return Err(RejectionCode::InvalidManifest);
        }
        let contents = git
            .local(&["show", &format!("{base}:{policy_path}")])
            .map_err(|_| RejectionCode::PolicyComparisonFailed)?;
        Ok(TrustedTestPolicy::parse(&contents, package)?.required_tests)
    }

    pub fn attach_grant(&mut self, grant: crate::pg::fleet::scheduler::Grant) {
        self.grant = Some(grant);
    }

    pub fn observed_parent(&self) -> &str {
        &self.observed_parent
    }

    pub async fn reserve_publication_lease(
        &self,
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, String> {
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or("Automated publication requires a durable worker lease")?;
        let generation =
            i64::try_from(lease.generation).map_err(|_| "Publication generation out of range")?;
        let mut renewal = lease
            .pool
            .begin()
            .await
            .map_err(|_| "Could not renew durable publication lease")?;
        sqlx::query("SET LOCAL lock_timeout = '2s'")
            .execute(&mut *renewal)
            .await
            .map_err(|_| "Could not renew durable publication lease")?;
        let renewed = sqlx::query_scalar::<_, bool>(
            "UPDATE factory_pending_starts
             SET lease_expires_at = GREATEST(lease_expires_at, clock_timestamp() + interval '180 seconds')
             WHERE id = $1::uuid AND claim_generation = $2 AND lease_owner = $3
               AND status = 'leased' AND lease_expires_at > clock_timestamp()
             RETURNING true",
        )
        .bind(&lease.task_id)
        .bind(generation)
        .bind(&lease.worker_id)
        .fetch_optional(&mut *renewal)
        .await
        .map_err(|_| "Could not renew durable publication lease")?;
        if renewed != Some(true) {
            return Err("Durable worker lease expired or was reclaimed".into());
        }
        renewal
            .commit()
            .await
            .map_err(|_| "Could not renew durable publication lease")?;

        let mut fence = lease
            .pool
            .begin()
            .await
            .map_err(|_| "Could not reserve durable publication lease")?;
        sqlx::query("SET LOCAL lock_timeout = '2s'")
            .execute(&mut *fence)
            .await
            .map_err(|_| "Could not reserve durable publication lease")?;
        let held = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM factory_pending_starts
             WHERE id = $1::uuid AND claim_generation = $2 AND lease_owner = $3
               AND status = 'leased' AND lease_expires_at > clock_timestamp()
             FOR UPDATE",
        )
        .bind(&lease.task_id)
        .bind(generation)
        .bind(&lease.worker_id)
        .fetch_optional(&mut *fence)
        .await
        .map_err(|_| "Could not reserve durable publication lease")?;
        if held != Some(true) {
            return Err("Durable worker lease expired or was reclaimed".into());
        }
        if let Some(grant) = &self.grant {
            grant.lock_publication(&mut fence, self.observed_parent()).await
                .map_err(|_| "The parent or compute grant was superseded")?;
        }
        Ok(fence)
    }

    pub async fn publication_lease_current(&self) -> Result<bool, String> {
        let Some(lease) = &self.publication_lease else {
            return Ok(false);
        };
        let generation =
            i64::try_from(lease.generation).map_err(|_| "Publication generation out of range")?;
        let active = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (
                 SELECT 1 FROM factory_pending_starts
                 WHERE id = $1::uuid AND claim_generation = $2 AND lease_owner = $3
                   AND status = 'leased' AND lease_expires_at > clock_timestamp()
             )",
        )
        .bind(&lease.task_id)
        .bind(generation)
        .bind(&lease.worker_id)
        .fetch_one(&lease.pool)
        .await
        .map_err(|_| "Could not verify the durable publication lease".to_owned())?;
        Ok(active)
    }

    pub async fn refresh_publication_lease(
        &self,
        fence: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    ) -> Result<bool, String> {
        let Some(lease) = &self.publication_lease else {
            return Ok(false);
        };
        let generation =
            i64::try_from(lease.generation).map_err(|_| "Publication generation out of range")?;
        let active = sqlx::query_scalar::<_, bool>(
            "UPDATE factory_pending_starts
             SET lease_expires_at = GREATEST(lease_expires_at, clock_timestamp() + interval '180 seconds')
             WHERE id = $1::uuid AND claim_generation = $2 AND lease_owner = $3
               AND status = 'leased' AND lease_expires_at > clock_timestamp()
             RETURNING true",
        )
        .bind(&lease.task_id)
        .bind(generation)
        .bind(&lease.worker_id)
        .fetch_optional(&mut **fence)
        .await
        .map_err(|_| "Could not refresh the durable publication lease".to_owned())?;
        Ok(active == Some(true))
    }

    pub async fn apply_patch(
        &mut self,
        patch: &str,
        cancel: Option<CancelFlag>,
    ) -> Result<String, PatchError> {
        let cancel = cancel.map_or(FetchCancellation::Never, FetchCancellation::Atomic);
        if cancel.cancelled() {
            return Err("Patch application was cancelled".into());
        }
        if patch.is_empty() || patch.len() > 2 * 1024 * 1024 || patch.contains('\0') {
            return Err(PatchError::Rejected(
                "patch must be nonempty, at most 2 MiB, and contain no NUL bytes".to_owned(),
            ));
        }
        let mut git = Git::new(self.workspace.path(), &self.roots.worktree)?;
        let base = self.applied_tree.as_deref().unwrap_or("HEAD");
        if !git
            .local(&["diff", "--name-only", "--ignore-submodules=none", "--"])?
            .is_empty()
            || !git
                .local(&["ls-files", "--others", "--exclude-standard", "-z"])?
                .is_empty()
            || !git
                .local(&[
                    "diff",
                    "--cached",
                    "--name-only",
                    "--ignore-submodules=none",
                    base,
                    "--",
                ])?
                .is_empty()
        {
            return Err("checkout changed before patch application".into());
        }
        let patch = patch_format::unified(patch, |path| {
            read_patched_file(&self.roots.worktree, path)
                .map_err(|error| format!("{path}: {error}"))
        })
        .map_err(PatchError::Rejected)?;
        let scratch = tempfile::tempdir_in(self.workspace.path()).map_err(|e| e.to_string())?;
        let input = scratch.path().join("change.patch");
        fs::write(
            &input,
            format!("{}\n", patch.strip_suffix('\n').unwrap_or(&patch)),
        )
        .map_err(|e| e.to_string())?;
        let input = input.to_str().ok_or("patch path is not UTF-8")?;
        git.index = Some(scratch.path().join("index"));
        git.local(&["read-tree", base])?;
        git.check_patch(input)?;
        // The verifier judges everything since the pinned base, so repairs are
        // compared with that as well and not with the tree before them.
        let tracked = git.local(&["ls-tree", "-r", "-z", "HEAD"])?;
        let changes = git.local(&[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--ignore-submodules=none",
            "HEAD",
            "--",
        ])?;
        let edits = self
            .check_edits(&tracked, &changes, scratch.path(), cancel.clone())
            .await;
        if cancel.cancelled() {
            return Err("Patch application was cancelled".into());
        }
        edits.map_err(PatchError::Rejected)?;
        let tree = git.local(&["write-tree"])?;
        let combined;
        let artifact = if self.applied_tree.is_some() {
            combined = git.replayable_diff(scratch.path(), &tree)?;
            combined.as_slice()
        } else {
            patch.as_bytes()
        };
        let artifact_id = self
            .artifact_store
            .as_ref()
            .map(|store| {
                store
                    .put_scoped(&self.artifact_access, artifact)
                    .map_err(|error| {
                        format!("could not store exact applied patch artifact: {error}")
                    })
            })
            .transpose()?;
        if let Some(previous) = self.applied_tree.as_deref() {
            self.invalidate_receipt(previous)?;
            self.invalidate_release_authorization(previous)?;
        }
        if self.receipt_root.is_some() {
            self.invalidate_receipt(&tree)?;
        }
        self.invalidate_release_authorization(&tree)?;
        git.index = None;
        git.local(&["apply", "--index", "--whitespace=error", "--", input])?;
        if git.local(&["write-tree"])? != tree {
            return Err("applied patch differs from the validated tree".into());
        }
        self.applied_artifact = artifact_id;
        self.applied_tree = Some(tree.clone());
        Ok(tree)
    }

    /// Tells an agent early what the independent verifier would refuse. The
    /// verifier decides with its own policy; what this server cannot know, it
    /// lets pass.
    async fn check_edits(
        &self,
        tracked: &str,
        changes: &str,
        scratch: &Path,
        cancel: FetchCancellation,
    ) -> Result<(), String> {
        let fixed = candidate::FixedPaths::read(&self.roots.worktree, tracked)?;
        fixed.check(changes)?;
        if let Some(grant) = &self.grant {
            grant.claim_paths(&candidate::changed_paths(changes)?).await
                .map_err(|_| "Another active grant owns these edits or this grant expired")?;
        }
        if let Some(lease) = &self.publication_lease
            && let Some(contract) = crate::pg::clause_contracts::task_contract(
                &lease.pool, &self.mapping.org_id, &self.mapping.factory_project_id,
                &lease.task_id, lease.generation,
            ).await.map_err(|_| "Unable to load the current change contract")?
            && let Some(plan) = contract.draft.get("verification")
        {
            let allowed = plan["editablePaths"].as_array().ok_or("Missing approved file scope")?;
            for path in candidate::changed_paths(changes)? {
                if !allowed.iter().any(|item| item.as_str() == Some(path.as_str())) {
                    return Err(format!("Change outside reviewed editable paths: {path}"));
                }
            }
        }
        let environment = |name| std::env::var_os(name).map(PathBuf::from);
        let toolchain = self.toolchain().or_else(|| {
            Some(Toolchain {
                cargo: environment("SCARLETT_CARGO")?,
                rustc: environment("SCARLETT_RUSTC")?,
            })
        });
        let (Some(policy_path), Some(Toolchain { cargo, rustc })) =
            (environment(exchange::POLICY_ENV), toolchain)
        else {
            return Ok(());
        };
        let Ok(policy) = exchange::VerifierPolicy::load(&policy_path) else {
            return Ok(());
        };
        if let Some(lease) = &self.publication_lease
            && let Some(contract) = crate::pg::clause_contracts::task_contract(
                &lease.pool, &self.mapping.org_id, &self.mapping.factory_project_id,
                &lease.task_id, lease.generation,
            ).await.map_err(|_| "Unable to load the current change contract")?
            && let Some(gate_config) = contract.draft.get("gate_config")
        {
            let frozen = crate::pg::protected_gate_freezes::load_frozen_gate(&lease.pool, &self.mapping.org_id, &self.mapping.factory_project_id, &lease.task_id, contract.version).await.map_err(|error| error.to_string())?;
            let paths = candidate::changed_paths(changes)?;
            let signoff: Option<scarlett_core::protected_core::OwnerSignoff> = contract.draft.get("owner_signoff").and_then(|v| serde_json::from_value(v.clone()).ok());
            scarlett_core::protected_core::recheck(frozen.as_ref(), gate_config, &paths, signoff.as_ref()).map_err(|error| error.to_string())?;
        }
        let Some(repository) = self.remote_url().and_then(|url| policy.repository(url)) else {
            return Ok(());
        };
        let build = candidate::TrustedBuild::read(
            &self.roots.worktree,
            fixed,
            &cargo,
            &rustc,
            scratch,
            cancel,
        )
        .await;
        let Ok(build) = build else {
            return Ok(());
        };
        let mut refusal = Ok(());
        for package in repository.packages() {
            let Ok(rules) = build.rules(&package.name, package.editable()) else {
                return Ok(());
            };
            match rules.check(changes) {
                Ok(()) => return Ok(()),
                error => refusal = refusal.and(error),
            }
        }
        refusal
    }

    pub async fn authorize_protected_integration(
        &self,
        tree: &str,
        target: &str,
        candidate_branch: &str,
        message: &str,
        package: &str,
        passed: u64,
    ) -> Result<ProtectedIntegrationAuthorization, String> {
        self.require_receipt(tree, candidate_branch, package, passed)
            .await?;
        let root = std::env::var_os(RELEASE_AUTHORIZATIONS_ENV)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Missing SCARLETT_RELEASE_AUTHORIZATIONS directory")?
            .canonicalize()
            .map_err(|_| "Release authorization directory unavailable")?;
        if paths_overlap(&root, &self.roots.worktree)
            || paths_overlap(&root, self.workspace.path())
            || paths_overlap(&root, &self.roots.temp)
        {
            return Err(
                "Release authorizations must live outside checkout and temporary roots".into(),
            );
        }
        if self.mapping.mirror_path.is_some() {
            return Err(
                "Protected integration requires a fresh checkout from the configured remote".into(),
            );
        }
        let repository = self
            .remote_url()
            .ok_or("Protected integration requires a configured remote")?;
        let target = publication::protected_target(target)
            .ok_or("Release authorization target is not a protected branch")?;
        validate_revision(tree).map_err(|_| "Release authorization tree is invalid")?;
        if self.applied_tree.as_deref() != Some(tree) {
            return Err("Release authorization tree does not match the applied checkout".into());
        }
        let path = root.join(format!("{}.json", tree));
        let metadata =
            fs::symlink_metadata(&path).map_err(|_| "Missing protected release authorization")?;
        if !metadata.is_file() || metadata.len() > 16_384 {
            return Err("Invalid protected release authorization file".into());
        }
        let bytes = fs::read(path).map_err(|_| "Release authorization read failed")?;
        if bytes.len() > 16_384 {
            return Err("Invalid protected release authorization file".into());
        }
        let signature_path = root.join(format!("{}.sig", tree));
        let signature_meta = fs::symlink_metadata(&signature_path)
            .map_err(|_| "Missing protected release authorization signature")?;
        if !signature_meta.is_file() || signature_meta.len() != 64 {
            return Err("Invalid protected release authorization signature".into());
        }
        let signature =
            fs::read(signature_path).map_err(|_| "Release authorization signature read failed")?;
        let key_path = std::env::var_os(RELEASE_PUBLIC_KEY_ENV)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("SCARLETT_RELEASE_PUBLIC_KEY must be an absolute raw Ed25519 public-key path")?
            .canonicalize()
            .map_err(|_| "Trusted release-owner public key unavailable")?;
        if paths_overlap(&key_path, &self.roots.worktree)
            || paths_overlap(&key_path, self.workspace.path())
            || paths_overlap(&key_path, &self.roots.temp)
            || paths_overlap(&key_path, &root)
        {
            return Err("Trusted release-owner key must live outside checkout, workspace, temp roots, and authorization files".into());
        }
        let key = fs::read(key_path).map_err(|_| "Trusted release-owner public key unavailable")?;
        if key.len() != 32 {
            return Err(
                "Trusted release-owner public key must contain exactly 32 raw bytes".into(),
            );
        }
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or("Automated publication requires a durable worker lease")?;
        let candidate_author = &lease.worker_id;
        let release_owner_id = std::env::var(RELEASE_OWNER_ID_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty() && value.trim() == value)
            .ok_or(
                "SCARLETT_RELEASE_OWNER_ID must identify the configured trusted release owner",
            )?;
        let raw: publication::ProtectedAuthorization = serde_json::from_slice(&bytes)
            .map_err(|_| "Protected release authorization is invalid")?;
        if !publication::verify_protected_authorization(
            &bytes,
            &signature,
            &key,
            &raw,
            candidate_author,
            &lease.task_id,
            lease.generation,
            &release_owner_id,
            repository,
            &format!("refs/heads/{target}"),
            tree,
            candidate_branch,
            message,
            &raw.expected_head,
            &self.mapping.revision,
            chrono::Utc::now().timestamp(),
        ) {
            return Err("Trusted release-owner authorization does not match the candidate, repository, target and expected head".into());
        }
        let effect_identity = serde_json::to_vec(&(
            lease.task_id.as_str(),
            lease.generation,
            repository,
            target,
            candidate_branch,
            &raw.expected_head[..],
            tree,
            raw.message.as_str(),
            candidate_author,
            raw.approver_id.as_str(),
        ))
        .map_err(|_| "Protected publication identity could not be encoded")?;
        Ok(ProtectedIntegrationAuthorization {
            tree: tree.to_owned(),
            candidate_branch: candidate_branch.to_owned(),
            target: format!("refs/heads/{target}"),
            repository: repository.to_owned(),
            expected_head: raw.expected_head,
            message: raw.message,
            author_id: candidate_author.to_owned(),
            approver_id: raw.approver_id,
            effect_id: blake3::hash(&effect_identity).to_hex().to_string(),
        })
    }

    // The operator owns this directory outside the writable checkout. The agent
    // cannot provide its own evidence in tool arguments or through stdout.
    fn invalidate_receipt(&self, tree: &str) -> Result<(), String> {
        let Some(path) = &self.receipt_root else {
            return Ok(());
        };
        if !path.is_absolute() {
            return Err("SCARLETT_VERIFIED_RECEIPTS must be an absolute directory".into());
        }
        let root = path
            .canonicalize()
            .map_err(|_| "Receipt directory unavailable")?;
        if paths_overlap(&root, &self.roots.worktree)
            || paths_overlap(&root, self.workspace.path())
            || paths_overlap(&root, &self.roots.temp)
        {
            return Err(
                "Verification receipts must live outside checkout and temporary roots".into(),
            );
        }
        remove_receipt_pair(&root, tree)
    }

    fn invalidate_release_authorization(&self, tree: &str) -> Result<(), String> {
        let Some(path) = std::env::var_os(RELEASE_AUTHORIZATIONS_ENV) else {
            return Ok(());
        };
        let root = PathBuf::from(path);
        if !root.is_absolute() {
            return Err("SCARLETT_RELEASE_AUTHORIZATIONS must be an absolute directory".into());
        }
        let root = root
            .canonicalize()
            .map_err(|_| "Release authorization directory unavailable")?;
        if paths_overlap(&root, &self.roots.worktree)
            || paths_overlap(&root, self.workspace.path())
            || paths_overlap(&root, &self.roots.temp)
        {
            return Err(
                "Release authorizations must live outside checkout and temporary roots".into(),
            );
        }
        remove_receipt_pair(&root, tree)
    }

    pub async fn require_receipt(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
    ) -> Result<(), String> {
        self.require_receipt_with(
            tree,
            branch,
            package,
            passed,
            || std::env::var_os("SCARLETT_VERIFIER_PUBLIC_KEY").map(PathBuf::from),
            || self.toolchain_version(),
        )
        .await
        .map(|_| ())
    }

    async fn require_receipt_with(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
        key: impl FnOnce() -> Option<PathBuf>,
        toolchain_policy: impl FnOnce() -> Option<String>,
    ) -> Result<(uuid::Uuid, serde_json::Value), String> {
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or("Automated publication requires a durable worker lease")?;
        if self.applied_tree.as_deref() != Some(tree) {
            return Err("Verification receipt tree does not match the applied checkout".into());
        }
        let policy = Git::new(self.workspace.path(), &self.roots.worktree)
            .and_then(|git| git.command(None))
            .map_err(|_| RejectionCode::PolicyComparisonFailed)
            .and_then(|mut command| {
                require_unchanged_verification_policy(&mut command, &self.mapping.revision, tree)
            });
        if let Err(code) = policy {
            return Err(
                Self::record_receipt_rejection(lease, tree, code, code.safe_message()).await,
            );
        }
        match self.inspect_receipt_with(tree, branch, package, passed, key, toolchain_policy)? {
            Ok((evidence, toolchain, public_key, signature)) => {
                if let Some(contract) = crate::pg::clause_contracts::task_contract(
                    &lease.pool, &self.mapping.org_id, &self.mapping.factory_project_id,
                    &lease.task_id, lease.generation,
                ).await.map_err(|error| error.to_string())? {
                    let receipt: serde_json::Value = serde_json::from_slice(&evidence).map_err(|_| "Invalid verification receipt")?;
                    crate::pg::clause_contracts::verify_matrix(&contract.draft, &receipt)?;
                }
                let reviewer = crate::pg::worker_keys::active_worker_for_key(
                    &lease.pool,
                    &self.mapping.factory_project_id,
                    &public_key,
                )
                .await
                .map_err(|error| format!("worker identity registry unavailable: {error}"))?;
                let Some(reviewer) = reviewer.filter(|identity| {
                    !lease.worker_principal.is_empty() && identity.worker_id != lease.worker_principal
                }) else {
                    return Err(Self::record_receipt_rejection(
                        lease,
                        tree,
                        RejectionCode::Authority,
                        "Verifier key is not enrolled for a different active worker; an operator can use dev verify enroll-worker",
                    )
                    .await);
                };
                let store = self
                    .artifact_store
                    .as_ref()
                    .ok_or("Artifact store is not configured")?;
                let artifact_id = self
                    .applied_artifact
                    .as_deref()
                    .ok_or("Applied patch artifact is unavailable")?;
                crate::evidence::publish_verification_evidence(
                    &lease.pool,
                    store,
                    &self.artifact_access,
                    &lease.worker_id,
                    tree,
                    &self.mapping.revision,
                    &toolchain,
                    passed,
                    artifact_id,
                    &evidence,
                )
                .await
                .map_err(|error| {
                    format!("could not publish verification evidence flight: {error}")
                })?;
                let document: serde_json::Value = serde_json::from_slice(&evidence)
                    .map_err(|_| "Invalid verification receipt")?;
                let trial_verification = serde_json::json!({
                    "document": document, "bytes": hex::encode(&evidence), "signature": hex::encode(signature),
                });
                Ok((reviewer.enrollment_id, trial_verification))
            }
            Err((code, message)) => {
                Err(Self::record_receipt_rejection(lease, tree, code, message).await)
            }
        }
    }

    /// Runs every receipt check without recording the outcome.
    fn inspect_receipt(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
    ) -> Result<Result<(), (RejectionCode, &'static str)>, String> {
        self.inspect_receipt_with(
            tree,
            branch,
            package,
            passed,
            || std::env::var_os("SCARLETT_VERIFIER_PUBLIC_KEY").map(PathBuf::from),
            || self.toolchain_version(),
        )
        .map(|result| result.map(|_| ()))
    }

    fn inspect_receipt_with(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
        key: impl FnOnce() -> Option<PathBuf>,
        toolchain_policy: impl FnOnce() -> Option<String>,
    ) -> Result<Result<(Vec<u8>, String, Vec<u8>, Vec<u8>), (RejectionCode, &'static str)>, String> {
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or("Automated publication requires a durable worker lease")?;
        let root = self.receipt_directory()?;
        let artifact_id = self
            .applied_artifact
            .as_deref()
            .ok_or("Applied patch artifact is unavailable")?;
        self.artifact_store
            .as_ref()
            .ok_or("Artifact store is not configured")?
            .get_scoped(artifact_id, &self.artifact_access)
            .map_err(|error| format!("applied patch artifact could not be fetched: {error}"))?;
        let receipt_path = root.join(format!("{tree}.json"));
        let unusable = match fs::symlink_metadata(&receipt_path) {
            Err(_) => Some("Missing independent tree receipt"),
            Ok(metadata) if !metadata.is_file() || metadata.len() > 16_384 => {
                Some("Invalid receipt file")
            }
            Ok(_) => None,
        };
        if let Some(message) = unusable {
            return Ok(Err((RejectionCode::InvalidReceipt, message)));
        }
        let receipt_bytes = fs::read(receipt_path).map_err(|_| "Receipt read failed")?;
        let public_key = self.verifier_public_key_with(&root, key)?;
        let signature_path = root.join(format!("{tree}.sig"));
        let unusable = match fs::symlink_metadata(&signature_path) {
            Err(_) => Some("Missing independent receipt signature"),
            Ok(metadata) if !metadata.is_file() || metadata.len() != 64 => {
                Some("Invalid independent receipt signature")
            }
            Ok(_) => None,
        };
        if let Some(message) = unusable {
            return Ok(Err((RejectionCode::InvalidSignature, message)));
        }
        let signature = fs::read(signature_path).map_err(|_| "Receipt signature read failed")?;
        let toolchain = toolchain_policy()
            .filter(|value| !value.trim().is_empty())
            .ok_or("Missing SCARLETT_VERIFIED_TOOLCHAIN policy")?;
        match publication::verify_receipt(
            &receipt_bytes,
            publication::ReceiptBinding {
                task_id: &lease.task_id,
                generation: lease.generation,
                worker_id: &lease.worker_id,
                tree,
                base: &self.mapping.revision,
                branch,
                repository: self
                    .remote_url()
                    .ok_or("Missing configured repository URL")?,
                package,
                passed,
                toolchain: &toolchain,
                artifact_id,
                public_key: &public_key,
                signature: &signature,
                now: chrono::Utc::now().timestamp(),
            },
        ) {
            Ok(()) => Ok(Ok((receipt_bytes, toolchain, public_key, signature))),
            Err(rejection) => {
                let code = RejectionCode::parse(rejection.code())
                    .ok_or_else(|| "Receipt rejection code is not registered".to_owned())?;
                Ok(Err((code, rejection.message())))
            }
        }
    }

    fn receipt_directory(&self) -> Result<PathBuf, String> {
        let root = self
            .receipt_root
            .as_ref()
            .filter(|path| path.is_absolute())
            .ok_or("Missing SCARLETT_VERIFIED_RECEIPTS directory")?
            .canonicalize()
            .map_err(|_| "Receipt directory unavailable")?;
        if paths_overlap(&root, &self.roots.worktree)
            || paths_overlap(&root, self.workspace.path())
            || paths_overlap(&root, &self.roots.temp)
        {
            return Err(
                "Verification receipts must live outside checkout and temporary roots".into(),
            );
        }
        Ok(root)
    }

    fn verifier_public_key(&self, root: &Path) -> Result<Vec<u8>, String> {
        self.verifier_public_key_with(root, || {
            std::env::var_os("SCARLETT_VERIFIER_PUBLIC_KEY").map(PathBuf::from)
        })
    }

    fn verifier_public_key_with(
        &self,
        root: &Path,
        key: impl FnOnce() -> Option<PathBuf>,
    ) -> Result<Vec<u8>, String> {
        let key_path = key()
            .filter(|path| path.is_absolute())
            .ok_or("SCARLETT_VERIFIER_PUBLIC_KEY must be an absolute raw Ed25519 public-key path")?
            .canonicalize()
            .map_err(|_| "Independent verifier public key is unavailable")?;
        if paths_overlap(&key_path, &self.roots.worktree)
            || paths_overlap(&key_path, self.workspace.path())
            || paths_overlap(&key_path, &self.roots.temp)
            || paths_overlap(&key_path, root)
        {
            return Err("Verifier public key must live outside checkout, workspace, temp roots, and receipts".into());
        }
        let public_key =
            fs::read(key_path).map_err(|_| "Independent verifier public key is unavailable")?;
        if public_key.len() != 32 {
            return Err("Independent verifier public key must contain exactly 32 raw bytes".into());
        }
        Ok(public_key)
    }

    async fn record_receipt_rejection(
        lease: &PublicationLease,
        tree: &str,
        code: RejectionCode,
        message: &str,
    ) -> String {
        tracing::warn!(
            task_id = lease.task_id,
            tree,
            code = code.as_str(),
            "publication refused: {message}"
        );
        let result = VerificationRejection::new(code)
            .record_pg(
                &lease.pool,
                RejectionContext {
                    task_id: &lease.task_id,
                    generation: lease.generation,
                    worker_id: &lease.worker_id,
                    tree,
                },
            )
            .await;
        if result.is_err() {
            return format!(
                "{}: {message}; could not persist typed receipt rejection",
                code.as_str()
            );
        }
        format!("{}: {message}", code.as_str())
    }

    async fn prepare_protected_effect(
        &self,
        authorization: &ProtectedIntegrationAuthorization,
        message: &str,
        tree: &str,
        parent: &str,
    ) -> Result<(String, i64, bool, Option<String>), publication::PublishError> {
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or(publication::PublishError::InactiveBinding)?;
        let generation = i64::try_from(lease.generation)
            .map_err(|_| publication::PublishError::EffectRecordUnavailable)?;
        let mut transaction = lease
            .pool
            .begin()
            .await
            .map_err(|_| publication::PublishError::EffectRecordUnavailable)?;
        sqlx::query(
            "INSERT INTO scarlett_protected_publication_effects
             (effect_id, task_id, generation, repository, destination, candidate_branch,
              expected_previous, tree, message, author_id, approver_id, outcome)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'prepared')
             ON CONFLICT (effect_id) DO NOTHING",
        )
        .bind(&authorization.effect_id)
        .bind(&lease.task_id)
        .bind(generation)
        .bind(&authorization.repository)
        .bind(&authorization.target)
        .bind(&authorization.candidate_branch)
        .bind(parent)
        .bind(tree)
        .bind(message)
        .bind(&authorization.author_id)
        .bind(&authorization.approver_id)
        .execute(&mut *transaction)
        .await
        .map_err(|_| publication::PublishError::EffectRecordUnavailable)?;
        let existing = sqlx::query_as::<
            _,
            (
                String,
                i64,
                String,
                String,
                String,
                String,
                String,
                String,
                String,
                String,
                i64,
                String,
                Option<String>,
            ),
        >(
            "SELECT task_id, generation, repository, destination, candidate_branch,
                    expected_previous, tree, message, author_id, approver_id, commit_timestamp,
                    outcome, candidate_commit
             FROM scarlett_protected_publication_effects WHERE effect_id = $1 FOR UPDATE",
        )
        .bind(&authorization.effect_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| publication::PublishError::EffectRecordUnavailable)?
        .ok_or(publication::PublishError::EffectRecordUnavailable)?;
        let (
            task_id,
            stored_generation,
            repository,
            destination,
            branch,
            expected,
            recorded_tree,
            recorded_message,
            author,
            approver,
            timestamp,
            outcome,
            recorded_commit,
        ) = existing;
        if task_id != lease.task_id
            || stored_generation != generation
            || repository != authorization.repository
            || destination != authorization.target
            || branch != authorization.candidate_branch
            || expected != parent
            || recorded_tree != tree
            || recorded_message != message
            || author != authorization.author_id
            || approver != authorization.approver_id
        {
            return Err(publication::PublishError::EffectIdentityConflict);
        }
        let published = outcome == "published";
        if !matches!(outcome.as_str(), "prepared" | "published")
            || (published && recorded_commit.is_none())
        {
            return Err(publication::PublishError::EffectIdentityConflict);
        }
        transaction
            .commit()
            .await
            .map_err(|_| publication::PublishError::EffectRecordUnavailable)?;
        Ok((
            authorization.effect_id.clone(),
            timestamp,
            published,
            recorded_commit,
        ))
    }

    async fn record_protected_effect_commit(
        &self,
        effect_id: &str,
        commit: &str,
    ) -> Result<(), publication::PublishError> {
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or(publication::PublishError::InactiveBinding)?;
        let updated = sqlx::query(
            "UPDATE scarlett_protected_publication_effects
             SET candidate_commit = $2
             WHERE effect_id = $1 AND task_id = $3 AND generation = $4
               AND (outcome = 'prepared' OR (outcome = 'published' AND candidate_commit = $2))
               AND (candidate_commit IS NULL OR candidate_commit = $2)",
        )
        .bind(effect_id)
        .bind(commit)
        .bind(&lease.task_id)
        .bind(
            i64::try_from(lease.generation)
                .map_err(|_| publication::PublishError::EffectRecordUnavailable)?,
        )
        .execute(&lease.pool)
        .await
        .map_err(|_| publication::PublishError::EffectRecordUnavailable)?;
        if updated.rows_affected() != 1 {
            return Err(publication::PublishError::EffectIdentityConflict);
        }
        Ok(())
    }

    async fn mark_protected_effect_published(
        &self,
        effect_id: &str,
        commit: &str,
    ) -> Result<(), publication::PublishError> {
        let lease = self
            .publication_lease
            .as_ref()
            .ok_or(publication::PublishError::InactiveBinding)?;
        mark_protected_effect_published_pg(
            &lease.pool,
            &lease.task_id,
            lease.generation,
            effect_id,
            commit,
        )
        .await
    }

    async fn require_delivery_integrity<'a, F, Fut, K, T>(
        &self,
        git: &Git<'a>,
        tree: &str,
        receipt_branch: &str,
        package: &str,
        passed: u64,
        active: &mut F,
        key: K,
        toolchain_policy: T,
    ) -> Result<(uuid::Uuid, serde_json::Value), publication::PublishError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
        K: FnOnce() -> Option<PathBuf>,
        T: FnOnce() -> Option<String>,
    {
        let staged = publication::run_bounded(
            git.command(None)
                .map_err(publication::PublishError::GitStart)?,
            &["write-tree"],
            active,
        )
        .await?;
        if staged.trim() != tree {
            return Err(publication::PublishError::InvalidRequest(
                "staged tree changed before delivery".into(),
            ));
        }
        self.require_receipt_with(tree, receipt_branch, package, passed, key, toolchain_policy)
            .await
            .map_err(|error| {
                publication::PublishError::InvalidRequest(format!(
                    "delivery receipt rejected: {error}"
                ))
            })
    }

    fn publishable_parent(
        &self,
        refs: &str,
        target: &str,
    ) -> Result<String, publication::PublishError> {
        let check = |parent: &str| {
            publication::check_remote_parent(refs, target, parent, MovedParentBoundary::Seal)
        };
        match check(&self.observed_parent) {
            Err(publication::PublishError::MovedParentAtSeal { observed_parent })
                if self.mapping.base_branch.is_some() =>
            {
                check(&observed_parent)
            }
            result => result,
        }
    }

    pub async fn publish<F, Fut, S, Sealed>(
        &self,
        tree: &str,
        branch: &str,
        package: &str,
        passed: u64,
        message: &str,
        authorized_repository: &str,
        authorization: Option<&ProtectedIntegrationAuthorization>,
        active: F,
        seal: S,
    ) -> Result<String, publication::PublishError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
        S: FnOnce(SealedPublication) -> Sealed,
        Sealed: Future<Output = Result<bool, publication::PublishError>>,
    {
        let mut active = active;
        let expected_tree = self
            .applied_tree
            .as_deref()
            .ok_or(publication::PublishError::NotVerified)?;
        if tree != expected_tree {
            return Err(publication::PublishError::NotVerified);
        }
        check_commit_message(message).map_err(publication::PublishError::InvalidRequest)?;
        let target = format!("refs/heads/{branch}");
        let protected_target = publication::protected_target(&target);
        let candidate = publication::is_candidate_target(&target);
        let protected_authorization = if candidate {
            if self.mapping.publish_branch.as_deref() != Some(branch) {
                return Err(publication::PublishError::InvalidRequest(
                    "publish branch does not match the configured candidate branch".to_owned(),
                ));
            }
            None
        } else {
            let authorization = authorization
                .ok_or(publication::PublishError::ProtectedIntegrationRequiresReleaseOwner)?;
            if protected_target.is_none()
                || authorization.target.strip_prefix("refs/heads/") != protected_target
                || authorization.tree != tree
                || authorization.candidate_branch
                    != self.mapping.publish_branch.as_deref().unwrap_or_default()
                || authorization.message != message
                || authorization.repository != authorized_repository
                || authorization.expected_head != self.mapping.revision
            {
                return Err(publication::PublishError::ProtectedIntegrationRequiresReleaseOwner);
            }
            Some(authorization)
        };
        let remote_url = self.mapping.remote_url.as_deref().ok_or_else(|| {
            publication::PublishError::InvalidRequest(
                "publishing requires a configured HTTPS remote".to_owned(),
            )
        })?;
        if remote_url != authorized_repository
            || protected_authorization
                .is_some_and(|authorization| authorization.repository != remote_url)
        {
            return Err(publication::PublishError::InvalidRequest(
                "publication authorization does not match the configured repository".to_owned(),
            ));
        }
        let git = Git::new(self.workspace.path(), &self.roots.worktree)
            .map_err(publication::PublishError::GitStart)?;
        let write_tree = publication::run_bounded(
            git.command(None)
                .map_err(publication::PublishError::GitStart)?,
            &["write-tree"],
            &mut active,
        )
        .await?;
        if write_tree.trim() != tree {
            return Err(publication::PublishError::InvalidRequest(
                "staged tree changed after verification".into(),
            ));
        }
        publication::run_bounded(
            git.command(None)
                .map_err(publication::PublishError::GitStart)?,
            &[
                "diff", "--shortstat", "--no-ext-diff", "--no-textconv",
                "--no-renames", &self.observed_parent, tree, "--",
            ],
            &mut active,
        )
        .await?;
        let remote = Some((&self.mapping, remote_url));
        let mut remote_parent = self.observed_parent.clone();
        if protected_authorization.is_none() {
            let refs_command = git
                .command(remote)
                .map_err(publication::PublishError::GitStart)?;
            let refs = publication::run_bounded(
                refs_command,
                &["ls-remote", "--symref", remote_url, "HEAD", &target],
                &mut active,
            )
            .await
            .map_err(|error| match error {
                publication::PublishError::InactiveBinding
                | publication::PublishError::Interrupted => error,
                _ => publication::PublishError::RemoteProbeFailed,
            })?;
            remote_parent = self.publishable_parent(&refs, &target)?;
        }
        let (effect_id, commit, previously_published) =
            if let Some(authorization) = protected_authorization {
                let (effect_id, timestamp, previously_published, recorded_commit) = self
                    .prepare_protected_effect(
                        authorization,
                        message,
                        tree,
                        &authorization.expected_head,
                    )
                    .await?;
                let mut commit_command = git
                    .command(None)
                    .map_err(publication::PublishError::GitStart)?;
                commit_command
                    .env("GIT_AUTHOR_DATE", format!("@{timestamp} +0000"))
                    .env("GIT_COMMITTER_DATE", format!("@{timestamp} +0000"));
                let commit = publication::run_bounded(
                    commit_command,
                    &[
                        "-c",
                        "user.name=Scarlett",
                        "-c",
                        "user.email=scarlett@localhost",
                        "commit-tree",
                        tree,
                        "-p",
                        &authorization.expected_head,
                        "-m",
                        message,
                    ],
                    &mut active,
                )
                .await?;
                let commit = commit.trim().to_owned();
                if recorded_commit
                    .as_ref()
                    .is_some_and(|recorded| recorded != &commit)
                {
                    return Err(publication::PublishError::EffectIdentityConflict);
                }
                if !active().await {
                    return Err(publication::PublishError::InactiveBinding);
                }
                if !previously_published {
                    self.record_protected_effect_commit(&effect_id, &commit)
                        .await?;
                }
                (effect_id, commit, previously_published)
            } else {
                let commit_command = git
                    .command(None)
                    .map_err(publication::PublishError::GitStart)?;
                if !active().await {
                    return Err(publication::PublishError::InactiveBinding);
                }
                let commit = publication::run_bounded(
                    commit_command,
                    &[
                        "-c",
                        "user.name=Scarlett",
                        "-c",
                        "user.email=scarlett@localhost",
                        "commit-tree",
                        tree,
                        "-p",
                        &self.mapping.revision,
                        "-m",
                        message,
                    ],
                    &mut active,
                )
                .await?;
                (String::new(), commit.trim().to_owned(), false)
            };
        let receipt_branch = protected_authorization
            .map_or(branch, |authorization| authorization.candidate_branch.as_str());
        let (verifier_enrollment, trial_verification) = self.require_delivery_integrity(
            &git,
            tree,
            receipt_branch,
            package,
            passed,
            &mut active,
            || std::env::var_os("SCARLETT_VERIFIER_PUBLIC_KEY").map(PathBuf::from),
            || self.toolchain_version(),
        )
        .await?;
        if !active().await {
            return Err(publication::PublishError::InactiveBinding);
        }
        let effect = Effect {
            org_id: self.mapping.org_id.clone(),
            project_id: self.mapping.factory_project_id.clone(),
            repository_id: self.mapping.project_repository_id.clone(),
            remote: remote_url.to_owned(),
            target: target.clone(),
            revision: commit.clone(),
        };
        let parent = protected_authorization.map_or(&self.mapping.revision, |authorization| {
            &authorization.expected_head
        });
        let objects = publication::sealed_objects(
            git.command(None)
                .map_err(publication::PublishError::GitStart)?,
            &commit,
            parent,
            &mut active,
        )
        .await?;
        if !seal(SealedPublication {
            effect,
            tree: tree.to_owned(),
            parent: parent.clone(),
            protected_effect_id: protected_authorization.map(|_| effect_id.clone()),
            verifier_enrollment,
            trial_verification: Some(trial_verification),
            objects,
        })
        .await?
        {
            return Err(publication::PublishError::InactiveBinding);
        }
        if let Some(authorization) = protected_authorization {
            publication::deliver_protected_effect(
                git.command(remote)
                    .map_err(publication::PublishError::GitStart)?,
                git.command(remote)
                    .map_err(publication::PublishError::GitStart)?,
                git.command(remote)
                    .map_err(publication::PublishError::GitStart)?,
                remote_url,
                &target,
                &authorization.expected_head,
                &commit,
                previously_published,
                active,
            )
            .await?;
            if !previously_published {
                self.mark_protected_effect_published(&effect_id, &commit)
                    .await?;
            }
        } else {
            publication::push_verified(
                git.command(remote)
                    .map_err(publication::PublishError::GitStart)?,
                git.command(remote)
                    .map_err(publication::PublishError::GitStart)?,
                remote_url,
                &commit,
                &target,
                &remote_parent,
                None,
                None,
                active,
            )
            .await
            .map_err(|error| match error {
                publication::PublishError::MovedParentAtDelivery { .. }
                    if candidate && self.mapping.base_branch.is_some() =>
                {
                    publication::PublishError::PushFailed
                }
                error => error,
            })?;
        }
        Ok(commit)
    }
}

pub async fn acknowledge_protected_effect<'e>(
    executor: impl PgExecutor<'e>,
    task_id: &str,
    generation: i64,
    effect_id: &str,
    commit: &str,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE scarlett_protected_publication_effects
         SET outcome = 'published', candidate_commit = $2,
             published_at = COALESCE(published_at, clock_timestamp())
         WHERE effect_id = $1 AND task_id = $3 AND generation = $4
           AND (outcome = 'prepared' OR (outcome = 'published' AND candidate_commit = $2))
           AND (candidate_commit IS NULL OR candidate_commit = $2)",
    )
    .bind(effect_id)
    .bind(commit)
    .bind(task_id)
    .bind(generation)
    .execute(executor)
    .await?;
    Ok(updated.rows_affected() == 1)
}

async fn mark_protected_effect_published_pg(
    pool: &PgPool,
    task_id: &str,
    generation: u64,
    effect_id: &str,
    commit: &str,
) -> Result<(), publication::PublishError> {
    let generation = i64::try_from(generation)
        .map_err(|_| publication::PublishError::EffectRecordUnavailable)?;
    if acknowledge_protected_effect(pool, task_id, generation, effect_id, commit)
        .await
        .map_err(|_| publication::PublishError::EffectRecordUnavailable)?
    {
        Ok(())
    } else {
        Err(publication::PublishError::EffectRecordUnavailable)
    }
}

/// Checks out the mapped repository at `pinned_parent`, the parent this start
/// is already bound to, or at the map's own revision when it has none yet.
/// A run whose memory is isolated from the project gets no checkout, unless it
/// is a `read_only_review`, which cannot write to or publish from it.
pub async fn provision(
    pool: &PgPool,
    binding: &RunBinding,
    roots: &AllowedRoots,
    publication_lease: Option<PublicationLease>,
    pinned_parent: Option<String>,
    repository_optional: bool,
    read_only_review: bool,
) -> Result<Option<Checkout>, String> {
    let scope = sqlx::query_as::<_, (String, String, Value)>(
        "SELECT b.org_id, b.factory_project_id, COALESCE(t.metadata, '{}'::jsonb) \
         FROM factory_run_bindings b \
         JOIN scarlett_threads t ON t.id = b.thread_id AND t.\"resourceId\" = b.resource_id \
         WHERE b.id::text = $1 AND b.session_id = $2 AND b.resource_id = $3 \
           AND b.thread_id = $4 AND b.status = 'active'",
    )
    .bind(&binding.id)
    .bind(&binding.session_id)
    .bind(&binding.resource_id)
    .bind(&binding.thread_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("repository checkout binding lookup failed: {error}"))?
    .ok_or_else(|| "repository checkout requires the matching active run binding".to_owned())?;

    let (org_id, project_id, metadata) = scope;
    let isolated = binding.resource_id == binding.session_id;
    if isolated && !read_only_review {
        return Ok(None);
    }
    if !isolated && project_id != binding.resource_id {
        return Err("repository checkout project scope changed".to_owned());
    }
    let repository_id = metadata
        .get("factoryProjectRepositoryId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    if let Some(repository_id) = repository_id {
        let linked = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_project_repositories r \
             JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id \
             JOIN projects p ON p.id::text = c.factory_project_id \
             WHERE r.id::text = $1 AND c.factory_project_id = $2 \
               AND p.org_id = $3)",
        )
        .bind(repository_id)
        .bind(&project_id)
        .bind(&org_id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("repository checkout link lookup failed: {error}"))?;
        if !linked {
            return Err("repository checkout link is outside the bound project".to_owned());
        }
    }
    let session_scope = sqlx::query_as::<_, (String, String, Option<String>)>(
        "SELECT org_id, factory_project_id, project_repository_id \
         FROM source_control_sessions WHERE session_id = $1",
    )
    .bind(&binding.session_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("repository checkout session scope lookup failed: {error}"))?;
    if let Some((session_org, session_project, session_repository)) = session_scope
        && (session_org != org_id
            || session_project != project_id
            || session_repository.as_deref() != repository_id)
    {
        return Err("repository checkout session is outside the bound link scope".to_owned());
    }

    let Some(map_path) = std::env::var_os(MAP_ENV) else {
        return if repository_id.is_some() && !repository_optional {
            Err(format!(
                "{MAP_ENV} must point to the trusted local repository map"
            ))
        } else {
            Ok(None)
        };
    };
    let map_path = PathBuf::from(map_path);
    let temp_root = roots
        .temp
        .canonicalize()
        .map_err(|error| format!("configured private temp root is unavailable: {error}"))?;
    let worktree_root = roots
        .worktree
        .canonicalize()
        .map_err(|error| format!("configured worktree root is unavailable: {error}"))?;
    let repository_id = repository_id.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let mapping = find_mapping(map_path, &org_id, &project_id, repository_id.as_deref())?;
        let mut mapping = match mapping {
            Some(mapping) => mapping,
            None if repository_optional => return Ok(None),
            None => return Err(missing_mapping()),
        };
        resolve_base(&mut mapping, &temp_root, pinned_parent)?;
        let artifact_store = match mapping.publish_branch.as_ref() {
            Some(_) => {
                let path = std::env::var_os("SCARLETT_ARTIFACT_STORE")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .ok_or("SCARLETT_ARTIFACT_STORE must be an absolute path")?;
                let store = ArtifactStore::open(&path)
                    .map_err(|error| format!("artifact store unavailable: {error}"))?;
                let store_root = path
                    .canonicalize()
                    .map_err(|error| format!("artifact store path unavailable: {error}"))?;
                if paths_overlap(&store_root, &worktree_root)
                    || paths_overlap(&store_root, &temp_root)
                {
                    return Err(
                        "Artifact store must be outside writable and sandbox temp roots".into(),
                    );
                }
                Some(store)
            }
            None => None,
        };
        provision_workspace(mapping, temp_root, artifact_store, publication_lease).map(Some)
    })
    .await
    .map_err(|error| format!("repository checkout worker failed: {error}"))?
}

fn load_mapping(
    map_path: PathBuf,
    org_id: &str,
    project_id: &str,
    repository_id: Option<&str>,
) -> Result<Mapping, String> {
    find_mapping(map_path, org_id, project_id, repository_id)?.ok_or_else(missing_mapping)
}

/// The remote and credential the trusted repository map holds for this scope.
pub fn mapped_remote(
    org_id: &str,
    project_id: &str,
    repository_id: Option<&str>,
) -> Result<Option<(String, Option<String>)>, String> {
    let Some(path) = std::env::var_os(MAP_ENV) else {
        return Ok(None);
    };
    let Some(mapping) = find_mapping(PathBuf::from(path), org_id, project_id, repository_id)?
    else {
        return Ok(None);
    };
    let token = remote_token(&mapping)?;
    Ok(mapping.remote_url.map(|url| (url, token)))
}

fn missing_mapping() -> String {
    "no trusted local repository mirror is mapped for this exact project scope".to_owned()
}

fn find_mapping(
    map_path: PathBuf,
    org_id: &str,
    project_id: &str,
    repository_id: Option<&str>,
) -> Result<Option<Mapping>, String> {
    if !map_path.is_absolute() {
        return Err(format!("{MAP_ENV} must be an absolute path"));
    }
    let bytes =
        fs::read(map_path).map_err(|error| format!("repository map read failed: {error}"))?;
    let mappings: Vec<Mapping> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("repository map is invalid: {error}"))?;
    let mut matching = mappings.into_iter().filter(|mapping| {
        mapping.org_id == org_id
            && mapping.factory_project_id == project_id
            && mapping.project_repository_id.as_deref() == repository_id
    });
    let mapping = matching.next();
    if matching.next().is_some() {
        return Err("repository map contains duplicate entries for this exact scope".to_owned());
    }
    Ok(mapping)
}

#[cfg(target_os = "linux")]
pub fn materialize_local_snapshot(
    target: &Path,
    mirror: &Path,
    revision: &str,
    lock: &fs::File,
) -> Result<(), String> {
    let format = if revision.len() == 64 {
        "sha256"
    } else {
        "sha1"
    };
    let mirror = mirror
        .canonicalize()
        .map_err(|err| format!("Local mirror unavailable: {err}"))?;
    let mirror = mirror.to_str().ok_or("Local mirror path must be UTF-8")?;
    let target = target
        .canonicalize()
        .map_err(|err| format!("Session checkout unavailable: {err}"))?;
    let git = Git::new(Path::new("/dev/null"), &target)?;
    let run = |args: &[&str]| git.snapshot(args, lock);
    if run(&["--git-dir", mirror, "rev-parse", "--is-bare-repository"])? != "true" {
        return Err("Session workspace requires a bare local mirror".into());
    }
    run(&[
        "init",
        "--quiet",
        "--template=",
        &format!("--object-format={format}"),
    ])?;
    run(&[
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-auto-maintenance",
        "--no-write-fetch-head",
        "--",
        mirror,
        revision,
    ])?;
    if run(&["cat-file", "-t", revision])? != "commit" {
        return Err("Session workspace pin must identify a commit object".into());
    }
    run(&[
        "checkout",
        "--quiet",
        "--detach",
        "--no-recurse-submodules",
        revision,
    ])?;
    if run(&["rev-parse", "HEAD"])? != revision {
        return Err("Session workspace checkout did not match its pin".into());
    }
    Ok(())
}

fn validate_branch_name(branch: &str) -> Result<(), String> {
    let workspace = tempfile::tempdir()
        .map_err(|error| format!("private Git home creation failed: {error}"))?;
    let git = Git::new(workspace.path(), workspace.path())?;
    // The name is only ever used after refs/heads/, so it cannot act as an
    // option or refspec, and check-ref-format refuses ':', '..', '@{' and
    // control characters.
    match git.local(&["check-ref-format", &format!("refs/heads/{branch}")]) {
        Ok(_) => Ok(()),
        Err(_) => Err(format!(
            "merge-request target branch {branch:?} is not a safe branch name"
        )),
    }
}

fn target_branch_base_blocking(
    mapping: &Mapping,
    scratch: &Path,
    head: &str,
    branch: &str,
) -> Result<String, String> {
    let source = format!("refs/heads/{branch}");
    // The fetched ref stays in a private namespace unique to this call, so
    // concurrent reviews of the same target cannot delete each other's ref,
    // and it is removed before returning so the mirror never exposes the
    // target branch.
    let unique = tempfile::Builder::new()
        .prefix("review-target-")
        .tempdir_in(scratch)
        .map_err(|error| format!("private review scratch creation failed: {error}"))?;
    let token = unique
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("private review scratch path is not UTF-8")?;
    let target = format!("refs/scarlett/review-target/{branch}-{token}");
    let fetched = match fetch_mirror(mapping, scratch, &source, &target, true) {
        Ok(commit) => Some(commit),
        Err(error) if mapping.remote_url.is_some() => {
            return Err(format!(
                "merge-request target branch {branch:?} could not be fetched: {error}"
            ));
        }
        Err(_) => None,
    };
    let mirror = mapping
        .mirror_path
        .as_ref()
        .ok_or("review target branch requires a local repository mirror")?;
    let mirror = mirror
        .canonicalize()
        .map_err(|error| format!("trusted repository mirror is unavailable: {error}"))?;
    let git = Git::new(scratch, scratch)?;
    let path = mirror
        .to_str()
        .ok_or("trusted repository mirror path is not UTF-8")?;
    let resolve = |name: &str| {
        git.local(&[
            "--git-dir",
            path,
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{name}^{{commit}}"),
        ])
    };
    let target_commit = match fetched {
        Some(commit) => commit,
        None => resolve(&source).map_err(|_| {
            format!("merge-request target branch {branch:?} is unavailable in the trusted mirror")
        })?,
    };
    let base = git.local(&["--git-dir", path, "merge-base", &target_commit, head]);
    // Deleted on every path once the commit id is known: a leftover ref
    // would block a later non-fast-forward fetch of the same branch.
    let _ = git.local(&["--git-dir", path, "update-ref", "-d", &target]);
    base.map_err(|error| {
        format!(
            "merge-request target branch {branch:?} shares no common ancestor with the reviewed change: {error}"
        )
    })
}

fn followed_branch(mapping: &Mapping) -> Result<Option<&str>, String> {
    let Some(branch) = mapping.revision.strip_prefix("refs/heads/") else {
        return Ok(None);
    };
    if branch.is_empty()
        || branch.starts_with("scarlett/")
        || !branch
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.'))
    {
        return Err(
            "repository revision must name a trusted branch outside the scarlett/ namespace"
                .to_owned(),
        );
    }
    if mapping.mirror_path.is_none() || mapping.remote_url.is_none() {
        return Err("following a branch requires both a local mirror and a remote URL".to_owned());
    }
    Ok(Some(&mapping.revision))
}

fn resolve_base(
    mapping: &mut Mapping,
    scratch: &Path,
    pinned_parent: Option<String>,
) -> Result<(), String> {
    let branch = followed_branch(mapping)?.map(str::to_owned);
    let revision = match (pinned_parent, &branch) {
        (Some(parent), _) if mapping.mirror_path.is_some() && mapping.remote_url.is_some() => {
            validate_revision(&parent)?;
            let pinned = format!("refs/scarlett/pinned/{parent}");
            fetch_mirror(mapping, scratch, &parent, &pinned, false)?
        }
        (Some(parent), _) => parent,
        (None, Some(branch)) => fetch_mirror(mapping, scratch, branch, branch, false)?,
        (None, None) => return Ok(()),
    };
    mapping.revision = revision;
    mapping.base_branch =
        branch.and_then(|branch| branch.strip_prefix("refs/heads/").map(str::to_owned));
    Ok(())
}

fn fetch_mirror(
    mapping: &Mapping,
    scratch: &Path,
    source: &str,
    target: &str,
    force: bool,
) -> Result<String, String> {
    validate_mapping_source(mapping)?;
    let (Some(mirror), Some(url)) = (&mapping.mirror_path, mapping.remote_url.as_deref()) else {
        return Err("following a branch requires both a local mirror and a remote URL".to_owned());
    };
    let mirror = mirror
        .canonicalize()
        .map_err(|error| format!("trusted repository mirror is unavailable: {error}"))?;
    let lock = fs::File::open(&mirror)
        .map_err(|error| format!("trusted repository mirror is unavailable: {error}"))?;
    lock.lock()
        .map_err(|error| format!("trusted repository mirror could not be locked: {error}"))?;
    let home = tempfile::Builder::new()
        .prefix("mirror-fetch-")
        .tempdir_in(scratch)
        .map_err(|error| format!("private Git home creation failed: {error}"))?;
    let git = Git::new(home.path(), &mirror)?;
    let resolve = |name: &str| {
        git.local(&[
            "--git-dir=.",
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{name}^{{commit}}"),
        ])
    };
    if !force
        && source != target
        && let Ok(present) = resolve(source)
    {
        return Ok(present);
    }
    git.run(
        &[
            "--git-dir=.",
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--",
            url,
            &format!("{source}:{target}"),
        ],
        Some((mapping, url)),
    )
    .map_err(|error| format!("trusted repository mirror could not be updated: {error}"))?;
    resolve(target)
}

const START_PLACEHOLDER: &str = "{start}";
const REVIEW_DIFF_LIMIT: usize = 2 * 1024 * 1024;

fn provision_workspace(
    mut mapping: Mapping,
    temp_root: PathBuf,
    artifact_store: Option<ArtifactStore>,
    publication_lease: Option<PublicationLease>,
) -> Result<Checkout, String> {
    validate_revision(&mapping.revision)?;
    validate_mapping_source(&mapping)?;
    if let Some(template) = mapping
        .publish_branch
        .take_if(|branch| branch.contains(START_PLACEHOLDER))
    {
        mapping.publish_branch = publication_lease
            .as_ref()
            .map(|lease| template.replace(START_PLACEHOLDER, &lease.task_id));
    }
    let tenant = mapping.org_id.clone();
    let resource = artifact_resource(
        &mapping.factory_project_id,
        mapping.project_repository_id.as_deref(),
    );
    let artifact_scope = ArtifactAccessScope::new(tenant, resource)
        .map_err(|_| "trusted artifact resource scope is invalid")?;
    let caller_scope = TrustedCallerScope::from_verified_database_scope(artifact_scope.clone());
    let artifact_access = AuthorizedAccess::authorize(&caller_scope, &artifact_scope)
        .map_err(|_| "trusted artifact access could not be authorized")?;
    let parent = temp_root
        .canonicalize()
        .map_err(|error| format!("configured private temp root is unavailable: {error}"))?;
    if !parent.is_dir() {
        return Err("configured private temp root must be a directory".to_owned());
    }
    let workspace = tempfile::Builder::new()
        .prefix("scarlett-run-")
        .rand_bytes(16)
        .tempdir_in(&parent)
        .map_err(|error| format!("private repository workspace creation failed: {error}"))?;
    set_private_permissions(workspace.path())?;
    let checkout_path = workspace.path().join("repository");
    let format = if mapping.revision.len() == 64 {
        "sha256"
    } else {
        "sha1"
    };
    let mut remote_url = None;
    let source = if let Some(mirror_path) = mapping.mirror_path.as_ref() {
        let mirror = mirror_path
            .canonicalize()
            .map_err(|error| format!("trusted repository mirror is unavailable: {error}"))?;
        let path = mirror
            .to_str()
            .ok_or("mirror path is not UTF-8")?
            .to_owned();
        let git = Git::new(workspace.path(), workspace.path())?;
        if git.local(&[
            "--git-dir",
            path.as_str(),
            "rev-parse",
            "--is-bare-repository",
        ])? != "true"
        {
            return Err("trusted repository source must be a bare local mirror".into());
        }
        source_overlay::create_independent(&git, &mirror, &checkout_path)?;
        path
    } else {
        let url = mapping.remote_url.as_deref().ok_or("missing remote URL")?;
        fs::create_dir(&checkout_path).map_err(|error| error.to_string())?;
        let git = Git::new(workspace.path(), &checkout_path)?;
        git.local(&[
            "init",
            "--quiet",
            "--template=",
            &format!("--object-format={format}"),
        ])?;
        remote_url = Some(url);
        url.to_owned()
    };
    let git = Git::new(workspace.path(), &checkout_path)?;
    let pinned_commit = format!("{}^{{commit}}", mapping.revision);
    if remote_url.is_some() || git.local(&["cat-file", "-e", &pinned_commit]).is_err() {
        git.run(
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--",
                &source,
                &mapping.revision,
            ],
            remote_url.map(|url| (&mapping, url)),
        )?;
    }
    if let Some(branch) = &mapping.publish_branch
        && git.local(&["check-ref-format", "--branch", branch])? != *branch
    {
        return Err("invalid publish branch".into());
    }
    if git.local(&["cat-file", "-t", &mapping.revision])? != "commit" {
        return Err("repository revision must identify a commit object".into());
    }
    git.local(&[
        "checkout",
        "--detach",
        "--no-recurse-submodules",
        &mapping.revision,
    ])?;
    let observed_parent = git.local(&["rev-parse", "HEAD"])?;
    if observed_parent != mapping.revision {
        return Err("checkout does not match the pinned revision".into());
    }
    let temp_path = workspace.path().join("temp");
    fs::create_dir(&temp_path)
        .map_err(|error| format!("private sandbox temp creation failed: {error}"))?;
    set_private_permissions(&temp_path)?;
    Ok(Checkout {
        roots: AllowedRoots {
            worktree: checkout_path,
            temp: temp_path,
        },
        workspace,
        mapping,
        observed_parent,
        applied_tree: None,
        applied_artifact: None,
        artifact_store,
        artifact_access,
        publication_lease,
        grant: None,
        receipt_root: std::env::var_os(VERIFIED_RECEIPTS_ENV).map(PathBuf::from),
    })
}

/// Names the artifact scope of one project repository. The independent
/// verifier derives the same name from its own operator policy.
pub(crate) fn artifact_resource(project: &str, repository: Option<&str>) -> String {
    format!(
        "project:{project}:repository:{}",
        repository.unwrap_or("unlinked")
    )
}

fn validate_mapping_source(mapping: &Mapping) -> Result<(), String> {
    if let Some(path) = &mapping.mirror_path
        && !path.is_absolute()
    {
        return Err("trusted repository mirror must be an absolute path".to_owned());
    }
    if let Some(url) = &mapping.remote_url {
        validate_remote_url(url)?;
    }
    if mapping.mirror_path.is_none() && mapping.remote_url.is_none() {
        return Err("repository mapping needs a local mirror or remote URL".to_owned());
    }
    if (mapping.publish_branch.is_some() || mapping.token_env.is_some())
        && mapping.remote_url.is_none()
    {
        return Err("publishing and remote credentials require a configured remote URL".to_owned());
    }
    if matches!(
        mapping.publish_branch.as_deref(),
        Some("" | "main" | "master" | "develop" | "trunk")
    ) {
        return Err("publish branch must be a named non-default feature branch".into());
    }
    if let Some(toolchain) = &mapping.toolchain
        && (!toolchain.cargo.is_absolute()
            || !toolchain.rustc.is_absolute()
            || toolchain.version.trim().is_empty())
    {
        return Err(
            "repository toolchain needs absolute cargo and rustc paths and the rustc -Vv output"
                .into(),
        );
    }
    if let Some(name) = &mapping.token_env
        && !name.strip_prefix("SCARLETT_GIT_").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
    {
        return Err("token_env must use the SCARLETT_GIT_ prefix".into());
    }
    if mapping.token_env.as_deref() == Some(GIT_CA_ENV) {
        return Err("token_env cannot use the Git CA file setting".into());
    }
    Ok(())
}

fn validate_remote_url(value: &str) -> Result<(), String> {
    let url = url::Url::parse(value).map_err(|_| "remote URL is invalid".to_owned())?;
    let host = url.host_str().unwrap_or_default();
    let safe = url.as_str() == value
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https"
            || (url.scheme() == "http" && host == "127.0.0.1" && url.port().is_some()));
    if safe {
        Ok(())
    } else {
        Err("remote URL must be HTTPS, or explicit-port loopback HTTP for tests, without credentials or query".to_owned())
    }
}

fn git_auth(mapping: &Mapping, remote_url: &str) -> Result<Option<GitAuth>, String> {
    Ok(remote_token(mapping)?.map(|secret| make_git_auth(remote_url, secret)))
}

fn remote_token(mapping: &Mapping) -> Result<Option<String>, String> {
    let Some(name) = mapping.token_env.as_deref() else {
        return Ok(None);
    };
    let secret = std::env::var(name)
        .map_err(|_| format!("configured Git credential variable {name} is unavailable"))?;
    if secret.is_empty() || secret.contains(['\r', '\n', '\0']) {
        return Err("configured Git credential is empty or contains control characters".to_owned());
    }
    Ok(Some(secret))
}

fn make_git_auth(remote_url: &str, secret: String) -> GitAuth {
    let encoded = BASE64.encode(format!("x-access-token:{secret}"));
    GitAuth {
        key: format!("http.{remote_url}.extraHeader"),
        header: format!("Authorization: Basic {encoded}"),
    }
}

pub(super) fn paths_overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[cfg(test)]
#[path = "checkout/receipt_gate_tests.rs"]
mod receipt_gate_tests;

#[cfg(test)]
mod effect_receipt_tests;

#[cfg(test)]
mod followed_branch_tests;

#[cfg(test)]
#[path = "checkout/loopback_tests.rs"]
mod loopback_tests;

#[cfg(test)]
mod receipt_invalidation_tests {
    use super::*;

    #[test]
    fn invalidation_removes_receipt_and_signature_before_reverification()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("tree.json"), b"old receipt")?;
        fs::write(root.path().join("tree.sig"), b"old signature")?;

        remove_receipt_pair(root.path(), "tree")?;

        assert!(!root.path().join("tree.json").exists());
        assert!(!root.path().join("tree.sig").exists());
        Ok(())
    }

    #[test]
    fn invalidation_fails_closed_on_non_file_receipts() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("tree.json"))?;
        assert!(remove_receipt_pair(root.path(), "tree").is_err());
        assert!(root.path().join("tree.json").is_dir());
        Ok(())
    }
}

fn remove_receipt_pair(root: &Path, tree: &str) -> Result<(), String> {
    for extension in ["json", "sig"] {
        let path = root.join(format!("{tree}.{extension}"));
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                fs::remove_file(&path)
                    .map_err(|_| "Could not invalidate prior verification receipt")?;
            }
            Ok(_) => return Err("Prior verification receipt has an invalid file type".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("Could not inspect prior verification receipt".into()),
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_patched_file(root: &Path, path: &str) -> Result<String, String> {
    use crate::session_runtime::workspace_fs::{WorkspacePath, read_checkout_file};
    let file = WorkspacePath::parse(path).map_err(|error| error.to_string())?;
    let bytes =
        read_checkout_file(root, &file, 2 * 1024 * 1024).map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|_| "the file is not UTF-8 text".to_owned())
}

#[cfg(not(target_os = "linux"))]
fn read_patched_file(root: &Path, path: &str) -> Result<String, String> {
    let file = root.join(path);
    if !fs::symlink_metadata(&file)
        .is_ok_and(|entry| entry.is_file() && entry.len() <= 2 * 1024 * 1024)
    {
        return Err("Expected an ordinary file up to 2 MiB".to_owned());
    }
    fs::read_to_string(file).map_err(|error| error.to_string())
}

pub const MAX_COMMIT_MESSAGE_BYTES: usize = 4096;

pub fn check_commit_message(message: &str) -> Result<(), String> {
    if message.trim().is_empty()
        || message.len() > MAX_COMMIT_MESSAGE_BYTES
        || message.contains('\0')
    {
        return Err(format!(
            "commit message must be nonempty, at most {MAX_COMMIT_MESSAGE_BYTES} bytes, and contain no NUL bytes; this one has {} bytes",
            message.len()
        ));
    }
    Ok(())
}

pub fn validate_revision(revision: &str) -> Result<(), String> {
    if matches!(revision.len(), 40 | 64)
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err("repository revision must be a full 40 or 64 character commit hash".to_owned())
    }
}

fn git_executable() -> Result<PathBuf, String> {
    let configured = std::env::var_os(GIT_ENV).map(PathBuf::from);
    let path = configured.unwrap_or_else(|| PathBuf::from("/usr/bin/git"));
    if !path.is_absolute() || !path.is_file() {
        return Err(format!("{GIT_ENV} must name an absolute git executable"));
    }
    path.canonicalize()
        .map_err(|error| format!("git executable is unavailable: {error}"))
}

struct Git<'a> {
    index: Option<PathBuf>,
    executable: PathBuf,
    home: &'a Path,
    cwd: &'a Path,
}

impl<'a> Git<'a> {
    fn new(home: &'a Path, cwd: &'a Path) -> Result<Self, String> {
        Ok(Self {
            executable: git_executable()?,
            index: None,
            home,
            cwd,
        })
    }
    // A repair artifact must reproduce the complete tree from the pinned revision.
    fn replayable_diff(&self, scratch: &Path, tree: &str) -> Result<Vec<u8>, String> {
        let path = scratch.join("combined.patch");
        let output = path.to_str().ok_or("patch path is not UTF-8")?;
        self.local(&[
            "diff",
            "--cached",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--output",
            output,
            "HEAD",
            "--",
        ])?;
        let len = fs::metadata(&path)
            .map_err(|error| error.to_string())?
            .len();
        if len == 0 || len > 2 * 1024 * 1024 {
            return Err("combined patch must be nonempty and at most 2 MiB".into());
        }
        self.local(&["read-tree", "HEAD"])?;
        self.local(&["apply", "--cached", "--whitespace=error", "--", output])?;
        if self.local(&["write-tree"])? != tree {
            return Err("combined patch does not reproduce the repaired tree".into());
        }
        fs::read(path).map_err(|error| error.to_string())
    }
    // Keep the immutable full range for paging, or fail before any verdict can
    // be offered. Do not buffer arbitrary git output before applying the cap.
    fn review_diff(&self, args: &[&str]) -> Result<String, String> {
        use std::io::Read;
        let mut child = self
            .command(None)?
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Git diff failed to start: {e}"))?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .ok_or_else(|| "Missing Git diff output".to_owned())
            .and_then(|out| {
                out.take(REVIEW_DIFF_LIMIT as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| format!("Reading Git diff failed: {e}"))
            });
        let status = child
            .wait()
            .map_err(|e| format!("Waiting for Git diff failed: {e}"))?;
        read?;
        if bytes.len() > REVIEW_DIFF_LIMIT {
            return Err("Review diff exceeds 2 MiB; refusing to review a partial change".into());
        }
        if !status.success() {
            return Err(format!("Git diff failed ({status})"));
        }
        String::from_utf8(bytes).map_err(|_| "Review diff is not valid UTF-8".into())
    }
    fn local(&self, args: &[&str]) -> Result<String, String> {
        self.run(args, None)
    }
    fn check_patch(&self, input: &str) -> Result<(), PatchError> {
        let output = self
            .command(None)?
            .args(["apply", "--cached", "--whitespace=error", "--", input])
            .output()
            .map_err(|error| format!("Git failed to start: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        if output.status.code().is_none_or(|code| code >= 124) {
            return Err(PatchError::Failed(format!(
                "Git apply failed ({})",
                output.status
            )));
        }
        let detail = String::from_utf8_lossy(&output.stderr).replace(input, "patch");
        let detail: String = detail.trim().chars().take(2000).collect();
        Err(PatchError::Rejected(format!(
            "The patch does not apply: {detail}"
        )))
    }
    #[cfg(target_os = "linux")]
    fn snapshot(&self, args: &[&str], lock: &fs::File) -> Result<String, String> {
        let lock = lock
            .try_clone()
            .map_err(|err| format!("Cannot retain the session lock for Git: {err}"))?;
        let mut command = self.command(None)?;
        command
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.cwd.parent().ok_or("Missing staging parent")?,
            )
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["-c", "core.fsmonitor=false", "-c", "fetch.fsckObjects=true"])
            .stdin(Stdio::from(lock))
            .stderr(Stdio::null());
        let output = command
            .args(args)
            .output()
            .map_err(|err| format!("Local Git failed to start: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "Pinned local Git operation failed ({})",
                output.status
            ));
        }
        String::from_utf8(output.stdout)
            .map(|value| value.trim_end_matches('\n').to_owned())
            .map_err(|_| "Unexpected local Git output".into())
    }

    fn command(&self, remote: Option<(&Mapping, &str)>) -> Result<Command, String> {
        #[expect(
            clippy::disallowed_methods,
            reason = "Git runs here with a cleared environment"
        )]
        let mut command = Command::new("/usr/bin/timeout");
        command
            .current_dir(self.cwd)
            .env_clear()
            .env("HOME", self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env(
                "GIT_ALLOW_PROTOCOL",
                if remote.is_some() {
                    "https:http"
                } else {
                    "file"
                },
            );
        if let Some(index) = &self.index {
            command.env("GIT_INDEX_FILE", index);
        }
        if let Some((_, url)) = remote
            && let Some(path) = std::env::var_os(GIT_CA_ENV)
        {
            if !url.starts_with("https://") {
                return Err("Git CA file can only be used with an HTTPS remote".to_owned());
            }
            let path = PathBuf::from(path);
            validate_git_ca_file(&path)?;
            command.env("GIT_SSL_CAINFO", path);
        }
        command
            .args(["--kill-after=5s", "120s"])
            .arg(&self.executable)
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
        if let Some((mapping, url)) = remote
            && let Some(auth) = git_auth(mapping, url)?
        {
            command
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", auth.key)
                .env("GIT_CONFIG_VALUE_0", auth.header);
        }
        Ok(command)
    }

    fn run(&self, args: &[&str], remote: Option<(&Mapping, &str)>) -> Result<String, String> {
        let output = self
            .command(remote)?
            .args(args)
            .output()
            .map_err(|e| format!("Git failed to start: {e}"))?;
        if !output.status.success() {
            return Err(format!("Git {} failed ({})", args[0], output.status));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end_matches('\n')
            .to_owned())
    }
}

fn validate_git_ca_file(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_file() || fs::File::open(path).is_err() {
        return Err("Git CA file must be an absolute readable file".to_owned());
    }
    Ok(())
}

fn set_private_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("private workspace permissions could not be set: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::error::Error;

    #[tokio::test]
    async fn protected_effect_published_acknowledgement_is_idempotent_in_postgres() {
        use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
        use std::str::FromStr;
        use uuid::Uuid;

        let Ok(url) = std::env::var("SCARLETT_PG_TEST_URL") else {
            return;
        };
        let options = PgConnectOptions::from_str(&url).expect("valid PostgreSQL URL");
        assert!(
            matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1"),
            "SCARLETT_PG_TEST_URL must point to disposable loopback PostgreSQL"
        );
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .expect("connect PG test URL");
        let schema = format!("protected_effect_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await
            .expect("create isolated schema");
        let migration = include_str!("../../../../migrations/protected-publication-effects.sql")
            .replace("public.", &format!("{schema}."));
        sqlx::raw_sql(&migration)
            .execute(&admin)
            .await
            .expect("install effect table in isolated schema");
        let options = PgConnectOptions::from_str(&url)
            .expect("valid PostgreSQL URL")
            .options([("search_path", schema.as_str())]);
        let pool_a = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .expect("connect first isolated schema session");
        let pool_b = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("connect second isolated schema session");
        let effect_id = "a".repeat(64);
        let expected = "b".repeat(40);
        let tree = "c".repeat(40);
        let commit = "d".repeat(40);
        let result = async {
            sqlx::query(
                "INSERT INTO scarlett_protected_publication_effects
                 (effect_id, task_id, generation, repository, destination, candidate_branch,
                  expected_previous, tree, candidate_commit, message, author_id, approver_id,
                  outcome, published_at)
                 VALUES ($1, 'task', 1, 'https://example.test/repo', 'refs/heads/main',
                         'scarlett/candidate', $2, $3, $4, 'release', 'author', 'approver',
                         'published', clock_timestamp())",
            )
            .bind(&effect_id).bind(&expected).bind(&tree).bind(&commit)
            .execute(&pool_a).await?;
            let first = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
                "SELECT published_at FROM scarlett_protected_publication_effects WHERE effect_id = $1",
            ).bind(&effect_id).fetch_one(&pool_a).await?;
            let (ack_a, ack_b) = tokio::join!(
                mark_protected_effect_published_pg(&pool_a, "task", 1, &effect_id, &commit),
                mark_protected_effect_published_pg(&pool_b, "task", 1, &effect_id, &commit),
            );
            ack_a.expect("first production acknowledgment succeeds");
            ack_b.expect("concurrent production acknowledgment is idempotent");
            let after = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
                "SELECT published_at FROM scarlett_protected_publication_effects WHERE effect_id = $1",
            ).bind(&effect_id).fetch_one(&pool_a).await?;
            assert_eq!(first, after, "concurrent replay preserves publication timestamp");
            let conflicting_commit = "e".repeat(40);
            let conflict = mark_protected_effect_published_pg(
                &pool_b, "task", 1, &effect_id, &conflicting_commit,
            ).await;
            assert_eq!(conflict, Err(publication::PublishError::EffectRecordUnavailable));
            Ok::<_, sqlx::Error>(())
        }.await;
        pool_a.close().await;
        pool_b.close().await;
        sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
            .execute(&admin)
            .await
            .expect("drop isolated schema");
        admin.close().await;
        result.expect("protected effect PostgreSQL assertions");
    }

    #[test]
    fn revision_requires_a_full_commit_hash() {
        assert!(validate_revision(&"a".repeat(40)).is_ok());
        assert!(validate_revision(&"b".repeat(64)).is_ok());
        assert!(validate_revision("main").is_err());
        assert!(validate_revision(&"a".repeat(39)).is_err());
    }

    #[test]
    fn remote_urls_and_git_credentials_are_scoped() {
        assert!(validate_remote_url("https://github.com/org/repo.git").is_ok());
        assert!(validate_remote_url("http://127.0.0.1:43123/org/repo.git").is_ok());
        assert!(validate_remote_url("http://example.com/org/repo.git").is_err());
        assert!(validate_remote_url("https://user:secret@example.com/org/repo.git").is_err());
        assert!(validate_remote_url("https://example.com/org/repo.git?token=x").is_err());
        let auth = make_git_auth(
            "https://github.com/org/repo.git",
            "fixture-secret".to_owned(),
        );
        assert_eq!(auth.key, "http.https://github.com/org/repo.git.extraHeader");
        assert_eq!(
            auth.header,
            format!(
                "Authorization: Basic {}",
                BASE64.encode("x-access-token:fixture-secret")
            )
        );
    }

    #[test]
    fn git_ca_file_requires_an_absolute_readable_file() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let ca = dir.path().join("ca.pem");
        fs::write(&ca, "local fixture")?;
        assert!(validate_git_ca_file(&ca).is_ok());
        assert!(validate_git_ca_file(Path::new("relative.pem")).is_err());
        assert!(validate_git_ca_file(&dir.path().join("missing.pem")).is_err());
        Ok(())
    }

    #[test]
    fn ca_file_setting_cannot_be_used_as_a_git_token() {
        let mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: "project".into(),
            project_repository_id: None,
            mirror_path: None,
            remote_url: Some("https://example.com/repo.git".into()),
            publish_branch: None,
            token_env: Some(GIT_CA_ENV.into()),
            revision: "a".repeat(40),
            toolchain: None,
            unattended: false,
            base_branch: None,
        };
        assert!(validate_mapping_source(&mapping).is_err());
    }

    #[test]
    fn only_one_exact_repository_scope_can_match() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("map.json");
        let entry = json!({"org_id":"local", "factory_project_id":"a", "project_repository_id":"link",
            "mirror_path":"/mirror.git", "revision":"a".repeat(40)});
        fs::write(&path, json!([entry]).to_string())?;
        let select = |org, project, link| load_mapping(path.clone(), org, project, link);
        assert_eq!(select("local", "a", Some("link"))?.revision, "a".repeat(40));
        for (org, project, link) in [
            ("other", "a", Some("link")),
            ("local", "b", Some("link")),
            ("local", "a", None),
            ("local", "a", Some("other")),
        ] {
            assert!(select(org, project, link).is_err());
        }
        fs::write(&path, json!([entry, entry]).to_string())?;
        assert!(select("local", "a", Some("link")).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn local_clone_retries_after_rejected_patch() -> Result<(), Box<dyn Error>> {
        let temp = tempfile::tempdir()?;
        let seed = temp.path().join("seed");
        let mirror = temp.path().join("trusted.git");
        let workspaces = temp.path().join("private-temp");
        fs::create_dir(&workspaces)?;
        let git = Git::new(temp.path(), temp.path())?;
        let run = |args: &[&str]| git.local(args);
        let path = seed.to_str().ok_or("utf8 path")?;
        run(&["init", "-q", path])?;
        run(&["-C", path, "config", "user.name", "Fixture"])?;
        run(&[
            "-C",
            path,
            "config",
            "user.email",
            "fixture@example.invalid",
        ])?;
        fs::write(seed.join("value.txt"), "pinned\n")?;
        fs::write(seed.join("second.txt"), "original\n")?;
        run(&["-C", path, "add", "value.txt", "second.txt"])?;
        run(&["-C", path, "commit", "-qm", "fixture"])?;
        let revision = run(&["-C", path, "rev-parse", "HEAD"])?;
        run(&["-C", path, "tag", "-a", "tag", "-m", "tag"])?;
        let tag = run(&["-C", path, "rev-parse", "tag"])?;
        fs::write(seed.join("value.txt"), "newer")?;
        run(&["-C", path, "commit", "-qam", "newer"])?;
        run(&[
            "clone",
            "--bare",
            "--no-local",
            path,
            mirror.to_str().ok_or("utf8 path")?,
        ])?;
        let mut mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: "project".into(),
            project_repository_id: Some("link".into()),
            mirror_path: Some(mirror),
            remote_url: None,
            token_env: None,
            publish_branch: None,
            revision: revision.trim().to_owned(),
            toolchain: None,
            unattended: false,
            base_branch: None,
        };
        let artifact_root = temp.path().join("artifacts");
        let receipts = temp.path().join("receipts");
        fs::create_dir(&receipts)?;
        let mut checkout = provision_workspace(
            mapping.clone(),
            workspaces.clone(),
            Some(ArtifactStore::open(&artifact_root)?),
            None,
        )?;
        checkout.receipt_root = Some(receipts);
        assert_eq!(
            fs::read_to_string(checkout.roots.worktree.join("value.txt"))?,
            "pinned\n"
        );
        for rejected_patch in [
            "diff --git a/throwaway.txt b/throwaway.txt\nnew file mode 100755\n--- /dev/null\n+++ b/throwaway.txt\n@@ -0,0 +1 @@\n+throwaway\n",
            "diff --git a/throwaway.txt b/throwaway.txt\nnew file mode 120000\n--- /dev/null\n+++ b/throwaway.txt\n@@ -0,0 +1 @@\n+value.txt\n\\ No newline at end of file\n",
        ] {
            let error = checkout
                .apply_patch(rejected_patch, None)
                .await
                .err()
                .ok_or("accepted")?;
            let PatchError::Rejected(error) = error else {
                return Err(error.into());
            };
            assert!(
                error.contains("throwaway.txt") && error.contains("ordinary files"),
                "{error}"
            );
        }
        // Without a verifier policy the server names only what no policy allows.
        let configuration = "diff --git a/.cargo/config.toml b/.cargo/config.toml\nnew file mode 100644\n--- /dev/null\n+++ b/.cargo/config.toml\n@@ -0,0 +1 @@\n+[build]\n";
        let error = checkout
            .apply_patch(configuration, None)
            .await
            .err()
            .ok_or("accepted")?
            .to_string();
        assert!(
            error.contains(".cargo/config.toml") && error.contains("no verifier policy"),
            "{error}"
        );
        assert!(!checkout.roots.worktree.join("throwaway.txt").exists());
        let git = Git::new(temp.path(), &checkout.roots.worktree)?;
        assert!(
            git.local(&["status", "--porcelain", "--untracked-files=all"])?
                .is_empty()
        );
        let patch = "diff --git a/value.txt b/value.txt\n--- a/value.txt\n+++ b/value.txt\n@@ -1 +1 @@\n-pinned\n+patched\n";
        let tree = checkout.apply_patch(patch, None).await?;
        assert_eq!(checkout.applied_tree(), Some(tree.as_str()));
        let artifact_id = checkout.artifact_id().ok_or("patch artifact missing")?;
        assert_eq!(
            ArtifactStore::open(&artifact_root)?
                .get_scoped(artifact_id, &checkout.artifact_access)?,
            patch.as_bytes()
        );
        assert_eq!(
            fs::read_to_string(checkout.roots.worktree.join("value.txt"))?,
            "patched\n"
        );
        let error = checkout
            .apply_patch(patch, None)
            .await
            .err()
            .ok_or("accepted")?;
        assert!(
            matches!(&error, PatchError::Rejected(reason) if reason.contains("value.txt") && !reason.contains("change.patch")),
            "{error}"
        );
        let repair = "--- a/value.txt\n+++ b/value.txt\n@@ -1 +1 @@\n-patched\n+fixed\n--- a/second.txt\n+++ b/second.txt\n@@ -1 +1 @@\n-original\n+updated\n";
        let second = checkout.roots.worktree.join("second.txt");
        fs::write(&second, "externally changed\n")?;
        assert!(matches!(
            checkout.apply_patch(repair, None).await,
            Err(PatchError::Failed(_))
        ));
        assert_eq!(fs::read_to_string(&second)?, "externally changed\n");
        fs::write(&second, "original\n")?;
        let repaired = checkout.apply_patch(repair, None).await?;
        assert_ne!(tree, repaired);
        assert_eq!(fs::read_to_string(&second)?, "updated\n");
        assert_eq!(
            fs::read_to_string(checkout.roots.worktree.join("value.txt"))?,
            "fixed\n"
        );
        let stored = ArtifactStore::open(&artifact_root)?.get_scoped(
            checkout
                .artifact_id()
                .ok_or("missing combined repair artifact")?,
            &checkout.artifact_access,
        )?;
        let mut fresh = provision_workspace(mapping.clone(), workspaces.clone(), None, None)?;
        assert_eq!(
            fresh
                .apply_patch(std::str::from_utf8(&stored)?, None)
                .await?,
            repaired
        );
        drop(fresh);
        let envelope = "*** Begin Patch\n*** Update File: value.txt\n@@\n-pinned\n+fixed\n*** Update File: second.txt\n@@\n-original\n+updated\n*** End Patch";
        let mut enveloped = provision_workspace(
            mapping.clone(),
            workspaces.clone(),
            Some(ArtifactStore::open(&artifact_root)?),
            None,
        )?;
        assert_eq!(enveloped.apply_patch(envelope, None).await?, repaired);
        let stored = ArtifactStore::open(&artifact_root)?.get_scoped(
            enveloped.artifact_id().ok_or("missing envelope artifact")?,
            &enveloped.artifact_access,
        )?;
        drop(enveloped);
        let mut replayed = provision_workspace(mapping.clone(), workspaces.clone(), None, None)?;
        assert_eq!(
            replayed
                .apply_patch(std::str::from_utf8(&stored)?, None)
                .await?,
            repaired
        );
        drop(replayed);
        drop(checkout);
        assert_eq!(fs::read_dir(&workspaces)?.count(), 0);
        for invalid in [tag.trim().to_owned(), "0".repeat(40)] {
            mapping.revision = invalid;
            assert!(provision_workspace(mapping.clone(), workspaces.clone(), None, None).is_err());
            assert_eq!(fs::read_dir(&workspaces)?.count(), 0);
        }
        Ok(())
    }
}
