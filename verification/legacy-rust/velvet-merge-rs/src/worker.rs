use std::env;
use std::fmt::Arguments;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::{SecondsFormat, Utc};
use tokio::fs;

use crate::cli::{FetchFailure, pass_failure};
use crate::config::{FleetConfig, Lane, Publication};
use crate::model::{Board, Candidate, MainHealth, PendingMerge, PullRequest, Reviewer, State, Wait, agreed_candidates};
use crate::pause::PauseSwitch;
use crate::process::{self, Failed, GateNotRun, gate_verdict};
use crate::receipt::{Binding, Receipts};

const FACTORY_DEFAULT: &str = "http://127.0.0.1:4111";
const LEGACY_OPT_IN: &str = "SCARLETT_VELVET_LEGACY_TARGET";
const REPOSITORY: &str = "lprior-repo/velvet-ballistics";
const PROJECTS: [&str; 2] = [
    "25f2524e-439f-4a78-b524-c13801228534",
    "21db83eb-7ae8-4284-a973-e454bb48c0ef",
];
/// What a git process killed inside `reset`, `checkout` or `merge` leaves behind.
const GIT_LOCKS: [&str; 2] = ["index.lock", "HEAD.lock"];

#[derive(serde::Deserialize)]
struct ProjectCatalog {
    projects: Vec<ProjectIdentity>,
}

#[derive(serde::Deserialize)]
struct ProjectIdentity {
    id: String,
    name: String,
}
const MAIN_REF: &str = "refs/remotes/origin/main";
const PULL_REF: &str = "refs/automerge/pull";
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);
const GATE_TIMEOUT: Duration = Duration::from_secs(14_400);

pub struct Worker {
    client: reqwest::Client,
    factory: String,
    coordination: PathBuf,
    workspace: PathBuf,
    scratch: PathBuf,
    state_file: PathBuf,
    targets: Vec<Target>,
    configured: bool,
    pause: PauseSwitch,
    /// Present when any target sets `requireSignedReceipt`.
    receipts: Option<Receipts>,
}

struct Target {
    repository: String,
    lane_key: String,
    project_id: String,
    project_name: String,
    owner_id: String,
    base: String,
    require_reviewer_identity: bool,
    require_signed_receipt: bool,
    coordination: PathBuf,
    workspace: PathBuf,
    scratch: PathBuf,
    state_file: PathBuf,
    lock_file: PathBuf,
}

impl Target {
    fn from_lane(lane: &Lane, publication: &Publication, home: &Path) -> Result<Self> {
        let safe: String = publication
            .target
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let workspace = lane
            .checkout
            .parent()
            .context("lane checkout has no parent")?
            .join(".scarlett-merge")
            .join(&safe);
        let state_file = lane.state_file.with_extension("merge.json");
        let lock_file = home
            .join(".local/state/scarlett/merge-locks")
            .join(format!("{safe}.lock"));
        Ok(Self {
            repository: publication.target.clone(),
            lane_key: lane.key.clone(),
            project_id: lane.project_id.clone(),
            project_name: lane.project_name.clone(),
            owner_id: lane.owner_id.clone(),
            base: publication.base.clone(),
            require_reviewer_identity: publication.require_reviewer_identity,
            require_signed_receipt: publication.require_signed_receipt,
            coordination: lane.checkout.clone(),
            workspace: workspace.clone(),
            scratch: workspace.join("target/t"),
            state_file,
            lock_file,
        })
    }
}

struct TargetLock {
    _file: std::fs::File,
}

impl TargetLock {
    async fn acquire(path: &Path) -> Result<Option<Self>> {
        let parent = path.parent().context("target lock has no parent")?;
        fs::create_dir_all(parent).await.context("create target lock directory")?;
        let parent = fs::canonicalize(parent).await.context("resolve target lock directory")?;
        let name = path.file_name().context("target lock has no file name")?;
        let canonical_path = parent.join(name);
        if let Ok(metadata) = fs::symlink_metadata(&canonical_path).await {
            if metadata.file_type().is_symlink() {
                return Err(anyhow!("target publication lock must not be a symlink"));
            }
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&canonical_path)
            .context("open target publication lock")?;
        let file_metadata = file.metadata().context("inspect opened target publication lock")?;
        let path_metadata = fs::symlink_metadata(&canonical_path).await.context("inspect target publication lock path")?;
        if !path_metadata.file_type().is_file()
            || file_metadata.dev() != path_metadata.dev()
            || file_metadata.ino() != path_metadata.ino()
        {
            return Err(anyhow!("target publication lock path changed during open"));
        }
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(error) => Err(error).context("lock publication target"),
        }
    }
}

enum MergeOutcome {
    Merged,
    Moved(String),
    /// Nothing was published or recorded; the next pass starts over.
    Held(String),
    Conflict(String),
    GateFailed { reason: String, main: String },
}

/// Why an approval may not merge, judged only by who recorded it.
fn identity_refusal(reviewer: Reviewer, required: bool) -> Option<&'static str> {
    match reviewer {
        Reviewer::Author => Some("refused, the approval was recorded by a session that worked on the change"),
        Reviewer::Disputed => Some("deferred, another card for this pull request has a different verdict on this head"),
        Reviewer::Unknown if required => {
            Some("deferred, the approval does not identify an independent reviewer of this head and requireReviewerIdentity is set")
        }
        Reviewer::Unknown | Reviewer::Independent => None,
    }
}

fn warn_unidentified(key: &str, reviewer: Reviewer) {
    if reviewer == Reviewer::Unknown {
        log(format_args!(
            "{key}: warning, the approval does not identify an independent reviewer; merging anyway because requireReviewerIdentity is not set"
        ));
    }
}

impl Worker {
    pub async fn from_env() -> Result<Self> {
        let home = env::home_dir().context("cannot resolve home directory")?;
        let workspace = home.join("src/isoloated/vb-automerge");
        let fleet = FleetConfig::from_env().await?;
        let configured = fleet.is_some();
        if !configured && env::var_os(LEGACY_OPT_IN).is_none_or(|value| value != "1") {
            return Err(anyhow!(
                "no merge target is configured. Set SCARLETT_FLEET_CONFIG to a fleet config with a publication target, or set {LEGACY_OPT_IN}=1 to merge approved pull requests of {REPOSITORY} into main"
            ));
        }
        let receipts = match &fleet {
            Some(config) if config.lanes().iter().filter_map(|lane| lane.publication.as_ref()).any(|publication| publication.require_signed_receipt) => {
                let builder_roots: Vec<_> = config.lanes().iter()
                    .flat_map(|lane| [lane.checkout.as_path(), lane.workspace_root.as_path()])
                    .collect();
                Some(Receipts::from_env(&builder_roots)?)
            }
            _ => None,
        };
        let targets = match fleet {
            Some(config) => config
                .lanes()
                .iter()
                .filter_map(|lane| lane.publication.as_ref().map(|publication| (lane, publication)))
                .map(|(lane, publication)| Target::from_lane(lane, publication, &home))
                .collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };
        Ok(Self {
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::limited(20))
                .timeout(HTTP_TIMEOUT)
                .build()?,
            factory: match env::var("FACTORY_URL") {
                Ok(url) => url,
                Err(env::VarError::NotPresent) => FACTORY_DEFAULT.to_owned(),
                Err(error) => return Err(error.into()),
            },
            coordination: home.join("src/velvet-ballistics"),
            scratch: workspace.join("target/t"),
            workspace,
            state_file: home.join(".local/state/scarlett/velvet-merge.json"),
            targets,
            configured,
            pause: PauseSwitch::from_env()?,
            receipts,
        })
    }

    pub async fn load_state(&self) -> Result<State> {
        State::load(&self.state_file).await
    }

    async fn validate_project(&self, target: &Target, project_name: &str) -> Result<()> {
        let response = self.client.get(format!("{}/web/factory/projects", self.factory)).send().await.map_err(|_| FetchFailure)?;
        if !response.status().is_success() {
            return Err(anyhow!("Factory project catalog -> {}", response.status()));
        }
        let catalog: ProjectCatalog = response.json().await.context("decode Factory project catalog")?;
        if !catalog.projects.iter().any(|project| project.id == target.project_id && project.name == project_name) {
            return Err(anyhow!("configured Factory project id/name mismatch"));
        }
        Ok(())
    }
    async fn approved_cards(&self, projects: &[String]) -> Result<Vec<Candidate>> {
        let mut verdicts = Vec::new();
        for project in projects {
            let url = format!("{}/web/factory/projects/{project}/work-items", self.factory);
            let response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|_| FetchFailure)?;

            let status = response.status();
            if !status.is_success() {
                return Err(work_items_http_error(project, status.as_u16()));
            }
            let board: Board = response
                .json()
                .await
                .with_context(|| format!("decode work items of {project}"))?;
            for card in board.work_items {
                verdicts.extend(card.into_verdict()?);
            }
        }
        Ok(agreed_candidates(verdicts))
    }

    async fn git_target(&self, target: &Target, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        process::run("git", args, cwd, &target.scratch, COMMAND_TIMEOUT).await
    }

    async fn gh_target(&self, target: &Target, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        process::run("gh", args, cwd, &target.scratch, COMMAND_TIMEOUT).await
    }

    async fn git(&self, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        process::run("git", args, cwd, &self.scratch, COMMAND_TIMEOUT).await
    }

    async fn gh(&self, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        process::run("gh", args, cwd, &self.scratch, COMMAND_TIMEOUT).await
    }

    /// Removes locks that a killed git left in the merge workspace. The caller
    /// holds the target lock, so no other worker can own them.
    async fn clear_stale_locks(&self, target: &Target, _held: &TargetLock) -> Result<()> {
        for name in GIT_LOCKS {
            let lock = target.workspace.join(".git").join(name);
            if let Err(error) = fs::symlink_metadata(&lock).await {
                if error.kind() == std::io::ErrorKind::NotFound {
                    continue;
                }
                return Err(error).with_context(|| format!("inspect {}", lock.display()));
            }
            if process::git_running_in(&target.workspace).context("look for running git processes")? {
                return Err(anyhow!("a git process still works in the merge workspace and may hold {}", lock.display()));
            }
            fs::remove_file(&lock).await.with_context(|| format!("remove stale {}", lock.display()))?;
            log(format_args!("{}: removed {} left by an interrupted git", target.repository, lock.display()));
        }
        Ok(())
    }

    async fn ensure_target_repo(&self, target: &Target, held: &TargetLock) -> Result<()> {
        let checkout = fs::canonicalize(&target.coordination).await.context("resolve configured checkout")?;
        fs::create_dir_all(&target.scratch).await.context("create target scratch directory")?;
        let git_root = self.git_target(target, &target.coordination, &["rev-parse", "--show-toplevel"]).await?;
        if Path::new(&git_root) != checkout {
            return Err(anyhow!("configured checkout does not match its Git root"));
        }
        fs::create_dir_all(&target.workspace).await.context("create target workspace")?;
        let remote = self.git_target(target, &target.coordination, &["remote", "get-url", "origin"]).await?;
        if fs::metadata(target.workspace.join(".git")).await.is_err() {
            self.git_target(target, &target.workspace, &["init"]).await?;
        }
        // The reset below discards edits. It must never reach the operator's
        // checkout through a link or a shared Git directory.
        let git_dir = self.git_target(target, &target.workspace, &["rev-parse", "--absolute-git-dir"]).await?;
        if Path::new(&git_dir) != target.workspace.join(".git") {
            return Err(anyhow!("merge workspace {} does not have its own Git directory", target.workspace.display()));
        }
        self.clear_stale_locks(target, held).await?;
        let remotes = self.git_target(target, &target.workspace, &["remote"]).await?;
        if remotes.lines().any(|name| name == "origin") {
            let existing = self.git_target(target, &target.workspace, &["remote", "get-url", "origin"]).await?;
            if existing != remote {
                return Err(anyhow!("target workspace origin does not match configured checkout"));
            }
        } else {
            self.git_target(target, &target.workspace, &["remote", "add", "origin", &remote]).await?;
        }
        if fs::metadata(target.workspace.join(".jj")).await.is_err() {
            process::run("jj", &["git", "init", "--colocate"], &target.workspace, &target.scratch, COMMAND_TIMEOUT).await?;
        }
        let (git_root, jj_root) = tokio::try_join!(
            self.git_target(target, &target.workspace, &["rev-parse", "--show-toplevel"]),
            process::run("jj", &["root"], &target.workspace, &target.scratch, COMMAND_TIMEOUT),
        )?;
        if Path::new(&git_root) != target.workspace || Path::new(&jj_root) != target.workspace {
            return Err(root_mismatch(&git_root, &jj_root, &target.workspace));
        }
        // Only this worker and its gates write here. Whatever they left, whether
        // they finished or were cut short, is not part of any approved head.
        self.git_target(target, &target.workspace, &["reset", "--hard"]).await?;
        // A reset leaves submodules alone. A gate that needs them checks them out.
        self.git_target(target, &target.workspace, &["submodule", "--quiet", "deinit", "--all", "--force"]).await?;
        let status = self.git_target(
            target,
            &target.workspace,
            &["status", "--porcelain", "--untracked-files=no"],
        ).await?;
        if !status.is_empty() {
            return Err(anyhow!("configured publication workspace has tracked changes"));
        }
        Ok(())
    }

    /// `None` when the gate passes, the end of its output when it rejects the
    /// change, and an error when it could not run.
    async fn gate_target(&self, target: &Target) -> Result<Option<String>, GateNotRun> {
        gate_verdict(process::run("moon", &["ci"], &target.workspace, &target.scratch, GATE_TIMEOUT).await)
    }

    async fn gate(&self) -> Result<Option<String>, GateNotRun> {
        gate_verdict(process::run("moon", &["ci"], &self.workspace, &self.scratch, GATE_TIMEOUT).await)
    }


    async fn checkout_main(&self) -> Result<String> {
        self.git(&self.workspace, &["checkout", "--detach", "--force", MAIN_REF]).await?;
        self.git(&self.workspace, &["clean", "-fdq", "-e", "target/"]).await?;
        Ok(self.git(&self.workspace, &["rev-parse", "HEAD"]).await?.to_lowercase())
    }

    async fn checkout_base(&self, target: &Target) -> Result<String> {
        let base_ref = format!("refs/remotes/origin/{}", target.base);
        self.git_target(target, &target.workspace, &["checkout", "--detach", "--force", &base_ref])
            .await?;
        // Twice forced, so that submodules of another head go too.
        self.git_target(target, &target.workspace, &["clean", "-ffdq", "-e", "target/"])
            .await?;
        Ok(self
            .git_target(target, &target.workspace, &["rev-parse", "HEAD"])
            .await?
            .to_lowercase())
    }

    async fn merge_one_target(
        &self,
        target: &Target,
        number: &str,
        sha: &str,
        branch: &str,
        key: &str,
        state: &mut State,
    ) -> Result<MergeOutcome> {
        let main_fetch = format!("+refs/heads/{}:refs/remotes/origin/{}", target.base, target.base);
        let head_fetch = format!("+refs/pull/{number}/head:{PULL_REF}");
        self.git_target(
            target,
            &target.workspace,
            &["fetch", "origin", &main_fetch, &head_fetch],
        )
        .await?;
        let head = self
            .git_target(
                target,
                &target.workspace,
                &["rev-parse", "--verify", &format!("{PULL_REF}^{{commit}}")],
            )
            .await?
            .to_lowercase();
        if head != sha {
            return Ok(MergeOutcome::Moved(format!("head moved to {} before merging", short_sha(&head))));
        }
        if let Some(reason) = self.receipt_refusal(target, sha, branch).await? {
            return Ok(MergeOutcome::Held(reason));
        }
        let main = self.checkout_base(target).await?;
        let base_sha = main.clone();
        let attempts = state.begin_attempt(key, &base_sha);
        state.pending = Some(PendingMerge {
            number: number.to_owned(),
            head: sha.to_owned(),
            base: target.base.clone(),
            base_sha: base_sha.clone(),
            merge_sha: String::new(),
            attempts,
            stale: false,
        });
        state.save(&target.state_file).await?;
        let message = format!("Merge pull request #{number} from {branch}");
        if let Err(error) = self
            .git_target(
                target,
                &target.workspace,
                &["merge", "--no-ff", "--no-edit", "-m", &message, sha],
            )
            .await
        {
            let reason = format!("conflicts with main:\n{}", error.report_tail());
            self.git_target(target, &target.workspace, &["merge", "--abort"])
                .await
                .context("abort conflicted merge")?;
            state.settle(key);
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Conflict(reason));
        }
        let tested_merge = self.git_target(target, &target.workspace, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.to_lowercase();
        if tested_merge == main {
            // GitHub can report a pull request as open after its head landed.
            state.settle(key);
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Held(format!("skipped, {} already contains this head", target.base)));
        }
        // A gate that could not run keeps its attempt, like a failed push.
        if let Some(output) = self.gate_target(target).await? {
            let reason = format!("fails `moon ci` merged onto {}:\n{output}", target.base);
            state.settle(key);
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::GateFailed { reason, main });
        }
        let gated_head = self.git_target(target, &target.workspace, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.to_lowercase();
        if gated_head != tested_merge {
            if let Some(pending) = state.pending.as_mut() {
                pending.stale = true;
            }
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Moved("staged merge changed while checks ran".to_owned()));
        }
        let main_fetch = format!("+refs/heads/{}:refs/remotes/origin/{}", target.base, target.base);
        let head_fetch = format!("+refs/pull/{number}/head:{PULL_REF}");
        self.git_target(target, &target.workspace, &["fetch", "origin", &main_fetch, &head_fetch]).await?;
        let current_base = self.git_target(target, &target.workspace, &["rev-parse", "--verify", &format!("refs/remotes/origin/{}^{{commit}}", target.base)]).await?.to_lowercase();
        let current_head = self.git_target(target, &target.workspace, &["rev-parse", "--verify", &format!("{PULL_REF}^{{commit}}")]).await?.to_lowercase();
        let candidate = Candidate {
            number: number.parse().context("invalid pull request number")?,
            head: sha.to_owned(),
            reviewer: Reviewer::Unknown,
        };
        // A failure here keeps the pending entry and its attempt: the gate can
        // take hours and must not run again on every pass while GitHub or the
        // Factory is down.
        let pr_text = self.gh_target(target, &target.coordination, &["pr", "view", number, "-R", &target.repository, "--json", "state,headRefOid,headRefName,baseRefName"])
            .await
            .context("revalidate pull request after gate")?;
        let pr: PullRequest = serde_json::from_str(&pr_text)
            .context("decode current pull request after gate")?;
        let refreshed = self.approved_cards(std::slice::from_ref(&target.project_id))
            .await
            .context("revalidate review approval after gate")?;
        if !refreshed.iter().any(|approved| {
            approved.number == candidate.number
                && approved.head == sha
                && identity_refusal(approved.reviewer, target.require_reviewer_identity).is_none()
        }) {
            if let Some(pending) = state.pending.as_mut() {
                pending.stale = true;
            }
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Moved("review approval changed while checks ran".to_owned()));
        }
        if current_base != main || current_head != sha || !pr.is_current(&candidate, &target.base) {
            if let Some(pending) = state.pending.as_mut() {
                pending.stale = true;
            }
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Moved("approval or base changed while checks ran".to_owned()));
        }
        self.git_target(target, &target.workspace, &["merge-base", "--is-ancestor", &main, &tested_merge]).await?;
        if !self.merge_parents_match(target, &tested_merge, &main, sha).await? {
            return Err(anyhow!("staged merge does not have the exact tested base and approved head as ordered parents"));
        }
        if let Some(reason) = self.receipt_refusal(target, sha, branch).await? {
            state.settle(key);
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Held(reason));
        }
        if let Some(pending) = state.pending.as_mut() {
            pending.merge_sha = tested_merge.clone();
        }
        state.save(&target.state_file).await?;
        if self.pause.engaged() {
            state.settle(key);
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Held("held, merging was paused before the push".to_owned()));
        }
        let destination = format!("refs/heads/{}", target.base);
        let lease = format!("--force-with-lease={destination}:{main}");
        match self.git_target(target, &target.workspace, &["push", "origin", &lease, &format!("{tested_merge}:{destination}")]).await {
            Ok(_) => {
                let pending = state.pending.clone().context("verified push has no pending merge")?;
                self.record_verified(target, state, &pending).await?;
                state.settle(key);
                state.save(&target.state_file).await?;
                Ok(MergeOutcome::Merged)
            }
            Err(error) => {
                // The push can fail after the remote accepted it. Unless it
                // landed, the saved merge SHA stays for the next pass to settle.
                let pending = state.pending.clone().context("failed push has no pending merge")?;
                if self.has_landed(target, &pending).await? {
                    self.record_verified(target, state, &pending).await?;
                    state.settle(key);
                    state.save(&target.state_file).await?;
                    Ok(MergeOutcome::Merged)
                } else {
                    Err(error.into())
                }
            }
        }
    }

    /// Why the head may not merge under `requireSignedReceipt`. The head must
    /// already be fetched into the target workspace.
    async fn receipt_refusal(&self, target: &Target, head: &str, branch: &str) -> Result<Option<String>> {
        if !target.require_signed_receipt {
            return Ok(None);
        }
        let receipts = self.receipts.as_ref().context("signed receipts are required but no verifier is configured")?;
        let tree = self.git_target(target, &target.workspace, &["rev-parse", "--verify", &format!("{head}^{{tree}}")]).await?;
        let origin = self.git_target(target, &target.workspace, &["remote", "get-url", "origin"]).await?;
        let binding = Binding { tree: &tree, branch, target: &target.repository, origin: &origin };
        let base = match receipts.verified_base(&binding) {
            Ok(base) => base,
            Err(reason) => return Ok(Some(format!("deferred, {reason}"))),
        };
        // The same tree on unrelated history could merge into something else.
        if self.git_target(target, &target.workspace, &["merge-base", "--is-ancestor", &base, head]).await.is_err() {
            return Ok(Some("deferred, the receipt was verified against a base this head does not contain".to_owned()));
        }
        Ok(None)
    }

    /// Re-reads the remote base and looks for exactly the pending merge: the
    /// tested commit with the tested base and approved head as its parents.
    async fn has_landed(&self, target: &Target, pending: &PendingMerge) -> Result<bool> {
        let remote_ref = format!("refs/remotes/scarlett/recovery/{}", pending.base);
        let branch = format!("refs/heads/{}", pending.base);
        let source_ref = format!("+{branch}:{remote_ref}");
        // A base that no longer exists cannot hold the merge.
        if self.git_target(target, &target.workspace, &["ls-remote", "origin", &branch]).await?.is_empty() {
            return Ok(false);
        }
        self.git_target(target, &target.workspace, &["fetch", "origin", &source_ref])
            .await
            .context("re-read the remote base to settle a pending merge")?;
        let merges = self.git_target(target, &target.workspace, &["rev-list", "--merges", "--parents", &remote_ref, "--"]).await?;
        Ok(merges.lines().any(|line| {
            line.split_whitespace()
                .map(str::to_lowercase)
                .eq([&pending.merge_sha, &pending.base_sha, &pending.head].map(|sha| sha.to_lowercase()))
        }))
    }

    async fn ensure_workspace(&self) -> Result<()> {
        if fs::metadata(self.workspace.join(".git")).await.is_err() {
            self.git(&self.coordination, &["fetch", "origin", "main"]).await?;
            let path = self.workspace.to_str().context("merge workspace is not UTF-8")?;
            self.git(&self.coordination, &["worktree", "add", "--detach", path, "origin/main"]).await?;
            process::run("jj", &["git", "init", "--colocate"], &self.workspace, &self.scratch, COMMAND_TIMEOUT).await?;
        }
        let (git_root, jj_root) = tokio::try_join!(
            self.git(&self.workspace, &["rev-parse", "--show-toplevel"]),
            process::run("jj", &["root"], &self.workspace, &self.scratch, COMMAND_TIMEOUT),
        )?;
        if Path::new(&git_root) != self.workspace || Path::new(&jj_root) != self.workspace {
            return Err(root_mismatch(&git_root, &jj_root, &self.workspace));
        }
        fs::create_dir_all(&self.scratch).await.context("create merge workspace scratch directory")
    }

    async fn merge_one(&self, number: &str, sha: &str, branch: &str) -> Result<MergeOutcome> {
        let main_fetch = format!("+refs/heads/main:{MAIN_REF}");
        let head_fetch = format!("+refs/pull/{number}/head:{PULL_REF}");
        self.git(&self.workspace, &["fetch", "origin", &main_fetch, &head_fetch]).await?;
        let head = self.git(&self.workspace, &["rev-parse", "--verify", &format!("{PULL_REF}^{{commit}}")]).await?.to_lowercase();
        if head != sha {
            return Ok(MergeOutcome::Moved(format!("head moved to {} before merging", short_sha(&head))));
        }
        let main = self.checkout_main().await?;
        let message = format!("Merge pull request #{number} from {branch}");
        if let Err(error) = self.git(&self.workspace, &["merge", "--no-ff", "--no-edit", "-m", &message, sha]).await {
            let reason = format!("conflicts with main:\n{}", error.report_tail());
            self.git(&self.workspace, &["merge", "--abort"]).await.context("abort conflicted merge")?;
            return Ok(MergeOutcome::Conflict(reason));
        }
        let tested_merge = self.git(&self.workspace, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.to_lowercase();
        if tested_merge == main {
            return Ok(MergeOutcome::Held("skipped, main already contains this head".to_owned()));
        }
        if let Some(output) = self.gate().await? {
            let reason = format!("fails `moon ci` merged onto main:\n{output}");
            return Ok(MergeOutcome::GateFailed { reason, main });
        }
        let gated_head = self.git(&self.workspace, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.to_lowercase();
        if gated_head != tested_merge {
            return Ok(MergeOutcome::Moved("staged merge changed while checks ran".to_owned()));
        }
        let current_main_refs = match self.git(&self.coordination, &["ls-remote", "origin", "refs/heads/main"]).await {
            Ok(refs) => refs,
            Err(error) => return Err(error).context("revalidate main after gate"),
        };
        let current_main = current_main_refs.split_whitespace().next().map_or_else(String::new, str::to_lowercase);
        let current_pull_refs = match self.git(
            &self.coordination,
            &["ls-remote", "origin", &format!("refs/pull/{number}/head")],
        ).await {
            Ok(refs) => refs,
            Err(error) => return Err(error).context("revalidate pull request head after gate"),
        };
        let current_head = current_pull_refs.split_whitespace().next().map_or_else(String::new, str::to_lowercase);
        let candidate = Candidate {
            number: number.parse().context("invalid pull request number")?,
            head: sha.to_owned(),
            reviewer: Reviewer::Unknown,
        };
        let pr_text = match self.gh(
            &self.coordination,
            &["pr", "view", number, "-R", REPOSITORY, "--json", "state,headRefOid,headRefName,baseRefName"],
        ).await {
            Ok(text) => text,
            Err(error) => return Err(error).context("revalidate pull request after gate"),
        };
        let pr: PullRequest = serde_json::from_str(&pr_text)
            .context("decode current pull request after gate")?;
        let approved = self.approved_cards(&PROJECTS.iter().map(|project| (*project).to_owned()).collect::<Vec<_>>()).await?;
        if current_main != main || current_head != sha || !pr.is_current(&candidate, "main")
            || !approved.iter().any(|item| {
                item.number == candidate.number && item.head == sha && identity_refusal(item.reviewer, false).is_none()
            })
        {
            return Ok(MergeOutcome::Moved("approval or base changed while checks ran".to_owned()));
        }
        self.git(&self.workspace, &["merge-base", "--is-ancestor", &main, &tested_merge]).await?;
        let parents = self.git(&self.workspace, &["rev-list", "--parents", "-n", "1", &tested_merge]).await?;
        let mut fields = parents.split_whitespace();
        let parent_match = fields.next().is_some_and(|commit| commit.eq_ignore_ascii_case(&tested_merge))
            && fields.next().is_some_and(|parent| parent.eq_ignore_ascii_case(&main))
            && fields.next().is_some_and(|parent| parent.eq_ignore_ascii_case(sha))
            && fields.next().is_none();
        if !parent_match {
            return Err(anyhow!("staged merge does not have the exact tested base and approved head as ordered parents"));
        }
        if self.pause.engaged() {
            return Ok(MergeOutcome::Held("held, merging was paused before the push".to_owned()));
        }
        let lease = format!("--force-with-lease=refs/heads/main:{main}");
        self.git(&self.workspace, &["push", "origin", &lease, &format!("{tested_merge}:refs/heads/main")]).await?;
        Ok(MergeOutcome::Merged)
    }

    async fn main_is_green(&self, state: &mut State, sha: &str) -> Result<bool> {
        if let Some(main) = &state.main
            && main.sha == sha
        {
            return Ok(main.green);
        }
        if self.checkout_main().await? != sha {
            return Err(main_moved_off(sha));
        }
        log(format_args!(
            "main {}: running moon ci on main alone to judge the failure",
            short_sha(sha)
        ));
        let green = self.gate().await?.is_none();
        state.main = Some(MainHealth {
            sha: sha.to_owned(),
            green,
        });
        state.save(&self.state_file).await?;
        let color = if green { "green" } else { "red" };
        log(format_args!("main {}: {color}", short_sha(sha)));
        Ok(green)
    }

    async fn refuse(
        &self,
        state: &mut State,
        key: String,
        number: &str,
        sha: &str,
        reason: &str,
    ) -> Result<()> {
        if self.pause.engaged() {
            log(format_args!("{key}: held, merging was paused before the verdict was written"));
            return Ok(());
        }
        let summary = reason.split_once('\n').map_or(reason, |(line, _)| line);
        state.refused.insert(key.clone(), summary.to_owned());
        state.save(&self.state_file).await?;
        let body = format!(
            "Approved head {} was not merged: it {}\n```\nPush a fix to this branch; the new head is reviewed and merged again.",
            short_sha(sha),
            reason.replacen('\n', "\n\n```\n", 1)
        );
        self.gh(
            &self.workspace,
            &["pr", "comment", number, "-R", REPOSITORY, "--body", &body],
        )
        .await?;
        log(format_args!("{key}: not merged, {summary}"));
        Ok(())
    }

    async fn configured_pass(&self, target: &Target) -> Result<()> {
        let lock = match TargetLock::acquire(&target.lock_file).await? {
            Some(lock) => lock,
            None => return Ok(()),
        };
        let mut state = State::load(&target.state_file).await?;
        if let Some(pending) = state.pending.clone().filter(|pending| !pending.merge_sha.is_empty()) {
            self.ensure_target_repo(target, &lock).await?;
            if self.has_landed(target, &pending).await? {
                self.record_verified(target, &mut state, &pending).await?;
                state.settle(&approval_key(target, &pending.number, &pending.head));
                state.save(&target.state_file).await?;
                log(format_args!("{}: recovered verified merge", pending.merge_sha));
                return Ok(());
            }
            // The push never landed. Drop the merge and evaluate the approval
            // again; its attempts stay counted. Should the lost push still
            // arrive, the lease on the base rejects a second merge.
            log(format_args!("{}: pending merge is not on the remote {}; starting over", pending.merge_sha, pending.base));
            state.pending = None;
            state.save(&target.state_file).await?;
        }
        self.validate_project(target, &target.project_name).await?;
        let approved = self.approved_cards(std::slice::from_ref(&target.project_id)).await?;
        if approved.is_empty() {
            return Ok(());
        }
        self.ensure_target_repo(target, &lock).await?;
        let remote_ref = format!("refs/heads/{}", target.base);
        let remote_refs = self.git_target(target, &target.workspace, &["ls-remote", "origin", &remote_ref]).await?;
        let live_base = remote_refs.split_whitespace().next().map_or_else(String::new, str::to_lowercase);
        state.retries.retain(|_, retry| retry.base_sha == live_base);
        for candidate in approved {
            let number = candidate.number.to_string();
            if self.pause.engaged() {
                return Ok(());
            }
            let key = approval_key(target, &number, &candidate.head);
            if state.refused.get(&key).is_some_and(|reason| !reason.is_empty())
            {
                continue;
            }
            if state.deferred.get(&key) == Some(&live_base) {
                log(format_args!("{key}: waiting, `moon ci` failed on {} {}; retried once {} moves", target.base, short_sha(&live_base), target.base));
                continue;
            }
            if let Some(wait) = state.retry_wait(&key, &live_base, Utc::now()) {
                if wait.scheduled {
                    state.pending = None;
                    state.save(&target.state_file).await?;
                }
                log_wait(&key, &wait, &target.base, &live_base);
                continue;
            }
            let pr: PullRequest = serde_json::from_str(&self.gh_target(target, &target.coordination, &["pr", "view", &number, "-R", &target.repository, "--json", "state,headRefOid,headRefName,baseRefName"]).await?)
                .context("decode current configured pull request")?;
            if !pr.is_current(&candidate, &target.base) {
                continue;
            }
            if let Some(reason) = identity_refusal(candidate.reviewer, target.require_reviewer_identity) {
                log(format_args!("{key}: {reason}"));
                continue;
            }
            warn_unidentified(&key, candidate.reviewer);
            let outcome = self.merge_one_target(target, &number, &candidate.head, &pr.head_ref_name, &key, &mut state).await?;
            if let MergeOutcome::Held(reason) = outcome {
                log(format_args!("{key}: {reason}"));
                continue;
            }
            self.handle_target_outcome(target, &mut state, key, &number, &candidate.head, outcome).await?;
            return Ok(());
        }
        Ok(())
    }

    async fn merge_parents_match(&self, target: &Target, merge: &str, base: &str, head: &str) -> Result<bool> {
        let parents = self.git_target(
            target,
            &target.workspace,
            &["rev-list", "--parents", "-n", "1", merge],
        ).await?;
        let mut fields = parents.split_whitespace();
        let commit = fields.next();
        let first = fields.next();
        let second = fields.next();
        Ok(commit.is_some_and(|commit| commit.eq_ignore_ascii_case(merge))
            && first.is_some_and(|parent| parent.eq_ignore_ascii_case(base))
            && second.is_some_and(|parent| parent.eq_ignore_ascii_case(head))
            && fields.next().is_none())
    }

    async fn record_verified(&self, target: &Target, state: &mut State, pending: &PendingMerge) -> Result<()> {
        let receipt = crate::model::VerifiedMerge {
            merge_sha: pending.merge_sha.to_lowercase(),
            lane_key: target.lane_key.clone(),
            project_id: target.project_id.clone(),
            owner_id: target.owner_id.clone(),
            target: target.repository.clone(),
            base: pending.base.clone(),
            base_sha: pending.base_sha.clone(),
            pull_request: pending.number.clone(),
            head_sha: pending.head.clone(),
            verified_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        };
        state.record_verified_merge(receipt);
        Ok(())
    }
    async fn handle_target_outcome(
        &self,
        target: &Target,
        state: &mut State,
        key: String,
        number: &str,
        sha: &str,
        outcome: MergeOutcome,
    ) -> Result<()> {
        match outcome {
            MergeOutcome::Moved(reason) => log(format_args!("{key}: {reason}; waits for its review")),
            MergeOutcome::Held(reason) => log(format_args!("{key}: {reason}")),
            MergeOutcome::Merged => log(format_args!("{key}: merged into {}", target.base)),
            MergeOutcome::Conflict(reason) => {
                if self.pause.engaged() {
                    log(format_args!("{key}: held, merging was paused before the verdict was written"));
                    return Ok(());
                }
                state.refused.insert(key.clone(), reason.clone());
                state.save(&target.state_file).await?;
                let body = format!("Approved head {} was not merged: {}", short_sha(sha), reason);
                self.gh_target(target, &target.workspace, &["pr", "comment", number, "-R", &target.repository, "--body", &body]).await?;
                log(format_args!("{key}: not merged"));
            }
            MergeOutcome::GateFailed { reason, main } => {
                state.pending = None;
                state.deferred.insert(key, main);
                state.save(&target.state_file).await?;
                log(format_args!("{reason}"));
            }
        }
        Ok(())
    }

    /// Merges one approved head of the legacy target. Returns whether that ends
    /// the pass.
    async fn merge_approved(&self, state: &mut State, key: &str, number: &str, head: &str, branch: &str) -> Result<bool> {
        let outcome = self.merge_one(number, head, branch).await?;
        if let MergeOutcome::Held(reason) = outcome {
            log(format_args!("{key}: {reason}"));
            return Ok(false);
        }
        self.handle_outcome(state, key.to_owned(), number, head, outcome).await?;
        Ok(true)
    }

    async fn handle_outcome(
        &self,
        state: &mut State,
        key: String,
        number: &str,
        sha: &str,
        outcome: MergeOutcome,
    ) -> Result<()> {
        match outcome {
            MergeOutcome::Conflict(reason) => self.refuse(state, key, number, sha, &reason).await?,
            MergeOutcome::GateFailed { reason, main } => {
                if self.main_is_green(state, &main).await? {
                    self.refuse(state, key, number, sha, &reason).await?;
                } else {
                    log(format_args!(
                        "{key}: gate failed, but main {} fails it too; retried once main moves",
                        short_sha(&main)
                    ));
                    state.deferred.insert(key, main);
                    state.save(&self.state_file).await?;
                }
            }
            MergeOutcome::Moved(reason) => log(format_args!("{key}: {reason}; waits for its review")),
            MergeOutcome::Held(reason) => log(format_args!("{key}: {reason}")),
            MergeOutcome::Merged => log(format_args!("{key}: merged into main")),
        }
        Ok(())
    }

    pub async fn pass(&self, state: &mut State) -> Result<()> {
        if self.pause.engaged() {
            return Ok(());
        }
        if self.configured {
            let mut failed = 0_usize;
            for target in &self.targets {
                if self.pause.engaged() {
                    break;
                }
                if let Err(error) = self.configured_pass(target).await {
                    log(format_args!("{}: {}", target.repository, pass_failure(&error)));
                    failed += 1;
                }
            }
            if failed > 0 {
                return Err(anyhow!("{failed} of {} merge targets failed", self.targets.len()));
            }
            return Ok(());
        }
        let projects = PROJECTS.iter().map(|project| (*project).to_owned()).collect::<Vec<_>>();
        let approved = self.approved_cards(&projects).await?;
        if approved.is_empty() {
            return Ok(());
        }
        let remote_refs = self
            .git(
                &self.coordination,
                &["ls-remote", "origin", "refs/heads/main"],
            )
            .await?;
        let live_main = remote_refs
            .split_whitespace()
            .next()
            .map_or_else(String::new, str::to_lowercase);
        state.retries.retain(|_, retry| retry.base_sha == live_main);
        for candidate in approved {
            let number = candidate.number.to_string();
            if self.pause.engaged() {
                return Ok(());
            }
            let key = format!("#{number}@{}", candidate.head);
            if state
                .refused
                .get(&key)
                .is_some_and(|reason| !reason.is_empty())
                || state.deferred.get(&key) == Some(&live_main)
            {
                continue;
            }
            if let Some(wait) = state.retry_wait(&key, &live_main, Utc::now()) {
                if wait.scheduled {
                    state.save(&self.state_file).await?;
                }
                log_wait(&key, &wait, "main", &live_main);
                continue;
            }
            let pr: PullRequest = serde_json::from_str(
                &self
                    .gh(
                        &self.coordination,
                        &[
                            "pr",
                            "view",
                            &number,
                            "-R",
                            REPOSITORY,
                            "--json",
                            "state,headRefOid,headRefName,baseRefName",
                        ],
                    )
                    .await?,
            )
            .context("decode current pull request")?;
            if !pr.is_current(&candidate, "main") {
                continue;
            }
            if let Some(reason) = identity_refusal(candidate.reviewer, false) {
                log(format_args!("{key}: {reason}"));
                continue;
            }
            warn_unidentified(&key, candidate.reviewer);
            self.ensure_workspace().await?;
            log(format_args!(
                "{key}: approved, merging onto main and running moon ci"
            ));
            let result = self.merge_approved(state, &key, &number, &candidate.head, &pr.head_ref_name).await;
            match &result {
                // Only this failure is counted here; the legacy target saves
                // nothing about a merge in progress.
                Err(error) if error.is::<GateNotRun>() => {
                    state.begin_attempt(&key, &live_main);
                    state.save(&self.state_file).await?;
                }
                Ok(_) if state.retries.shift_remove(&key).is_some() => state.save(&self.state_file).await?,
                _ => {}
            }
            if result? {
                return Ok(());
            }
        }
        Ok(())
    }
}

fn log_wait(key: &str, wait: &Wait, base: &str, base_sha: &str) {
    log(format_args!(
        "{key}: not published after {} attempts on {base} {}; next attempt after {}, or once {base} moves. The failed passes above say why, for example a gate that could not run, rejected push credentials or branch protection",
        wait.attempts, short_sha(base_sha), wait.until
    ));
}

fn approval_key(target: &Target, number: &str, head: &str) -> String {
    format!("{}#{number}@{head}", target.repository)
}

fn short_sha(sha: &str) -> &str {
    sha.get(..12).map_or(sha, |prefix| prefix)
}

pub fn log(message: Arguments<'_>) {
    println!(
        "{} {message}",
        Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
    );
}

fn work_items_http_error(project: &str, status: u16) -> anyhow::Error {
    anyhow!("work items of {project} -> {status}")
}

fn root_mismatch(git_root: &str, jj_root: &str, workspace: &Path) -> anyhow::Error {
    anyhow!(
        "workspace roots differ: git {git_root}, jj {jj_root}; expected {}",
        workspace.display()
    )
}

fn main_moved_off(sha: &str) -> anyhow::Error {
    anyhow!("main moved off {} before its own gate", short_sha(sha))
}

#[cfg(test)]
mod target_lock_tests {
    use super::TargetLock;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn test_dir() -> Result<PathBuf, Box<dyn std::error::Error>> {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "velvet-merge-lock-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

    #[tokio::test]
    async fn rejects_symlink_lock_files() -> Result<(), Box<dyn std::error::Error>> {
        let directory = test_dir()?;
        let target = directory.join("unrelated");
        let link = directory.join("target.lock");
        std::fs::write(&target, b"unlocked")?;
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(TargetLock::acquire(&link).await.is_err());
        assert_eq!(std::fs::read(&target)?, b"unlocked");
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[tokio::test]
    async fn canonicalizes_lock_parent_before_acquiring() -> Result<(), Box<dyn std::error::Error>> {
        let directory = test_dir()?;
        let real = directory.join("real");
        let alias = directory.join("alias");
        std::fs::create_dir(&real)?;
        std::os::unix::fs::symlink(&real, &alias)?;
        let lock = TargetLock::acquire(&alias.join("target.lock")).await?;
        assert!(lock.is_some());
        assert!(real.join("target.lock").exists());
        assert!(TargetLock::acquire(&real.join("target.lock")).await?.is_none());
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }
}

#[cfg(test)]
mod error_recording_tests {
    use super::{main_moved_off, root_mismatch, work_items_http_error};
    use std::path::Path;

    
    #[tokio::test(flavor = "current_thread")]
    async fn refused_factory_connection_maps_to_fetch_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::net::TcpListener;
        use std::path::PathBuf;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        drop(listener);
        let worker = super::Worker {
            client: reqwest::Client::builder().no_proxy().build()?,
            factory: format!("http://{address}"),
            coordination: PathBuf::new(),
            workspace: PathBuf::new(),
            scratch: PathBuf::new(),
            state_file: PathBuf::new(),
            targets: Vec::new(),
            configured: false,
            pause: Default::default(),
            receipts: None,
        };
        let error =
            worker.approved_cards(&["project".to_owned()]).await.err().ok_or_else(|| {
                std::io::Error::other("refused connection unexpectedly succeeded")
            })?;
        let failure = error
            .downcast_ref::<super::FetchFailure>()
            .ok_or_else(|| std::io::Error::other("connection error was not mapped"))?;
        assert_eq!(failure.to_string(), "TypeError: fetch failed");
        Ok(())
    }
}
