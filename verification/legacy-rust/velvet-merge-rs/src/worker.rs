use std::env;
use std::fmt::Arguments;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::{SecondsFormat, Utc};
use tokio::fs;

use crate::cli::FetchFailure;
use crate::config::{FleetConfig, Lane, Publication};
use crate::model::{Board, Candidate, MainHealth, PendingMerge, PullRequest, State};
use crate::process::{self, Failed};

const FACTORY_DEFAULT: &str = "http://127.0.0.1:4111";
const REPOSITORY: &str = "lprior-repo/velvet-ballistics";
const PROJECTS: [&str; 2] = [
    "25f2524e-439f-4a78-b524-c13801228534",
    "21db83eb-7ae8-4284-a973-e454bb48c0ef",
];
const MAX_RECOVERY_ATTEMPTS: u8 = 3;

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
}

struct Target {
    repository: String,
    lane_key: String,
    project_id: String,
    project_name: String,
    owner_id: String,
    base: String,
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
    Conflict(String),
    GateFailed { reason: String, main: String },
}

impl Worker {
    pub async fn from_env() -> Result<Self> {
        let home = env::home_dir().context("cannot resolve home directory")?;
        let workspace = home.join("src/isoloated/vb-automerge");
        let fleet = FleetConfig::from_env().await?;
        let configured = fleet.is_some();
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
        let mut approved = Vec::new();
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
                approved.extend(card.into_candidate()?);
            }
        }
        Ok(approved)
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

    async fn ensure_target_repo(&self, target: &Target) -> Result<()> {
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

    async fn gate_target(&self, target: &Target) -> Result<String, Failed> {
        process::run(
            "moon",
            &["ci"],
            &target.workspace,
            &target.scratch,
            GATE_TIMEOUT,
        )
        .await
    }

    async fn gate(&self) -> Result<String, Failed> {
        process::run("moon", &["ci"], &self.workspace, &self.scratch, GATE_TIMEOUT).await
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
        self.git_target(target, &target.workspace, &["clean", "-fdq", "-e", "target/"])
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
        let main = self.checkout_base(target).await?;
        let base_sha = main.clone();
        let attempts = state
            .pending
            .as_ref()
            .filter(|pending| {
                pending.number == number
                    && pending.head.eq_ignore_ascii_case(sha)
                    && pending.base == target.base
                    && pending.base_sha == base_sha
            })
            .map_or(0, |pending| pending.attempts);
        if attempts >= MAX_RECOVERY_ATTEMPTS {
            return Ok(MergeOutcome::Moved("bounded recovery exhausted".to_owned()));
        }
        state.pending = Some(PendingMerge {
            number: number.to_owned(),
            head: sha.to_owned(),
            base: target.base.clone(),
            base_sha: base_sha.clone(),
            merge_sha: String::new(),
            attempts: attempts.saturating_add(1),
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
            state.pending = None;
            state.save(&target.state_file).await?;
            return Ok(MergeOutcome::Conflict(reason));
        }
        let tested_merge = self.git_target(target, &target.workspace, &["rev-parse", "--verify", "HEAD^{commit}"]).await?.to_lowercase();
        if let Err(error) = self.gate_target(target).await {
            let reason = format!("fails `moon ci` merged onto {}:\n{}", target.base, error.report_tail());
            state.pending = None;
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
        };
        let pr_text = match self.gh_target(target, &target.coordination, &["pr", "view", number, "-R", &target.repository, "--json", "state,headRefOid,headRefName,baseRefName"]).await {
            Ok(text) => text,
            Err(error) => {
                state.pending = None;
                state.save(&target.state_file).await?;
                return Err(error).context("revalidate pull request after gate");
            }
        };
        let pr: PullRequest = match serde_json::from_str(&pr_text) {
            Ok(pr) => pr,
            Err(error) => {
                state.pending = None;
                state.save(&target.state_file).await?;
                return Err(error).context("decode current pull request after gate");
            }
        };
        let refreshed = match self.approved_cards(std::slice::from_ref(&target.project_id)).await {
            Ok(refreshed) => refreshed,
            Err(error) => {
                state.pending = None;
                state.save(&target.state_file).await?;
                return Err(error).context("revalidate review approval after gate");
            }
        };
        if !refreshed.iter().any(|approved| approved.number == candidate.number && approved.head == sha) {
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
        if let Some(pending) = state.pending.as_mut() {
            pending.merge_sha = tested_merge.clone();
        }
        state.save(&target.state_file).await?;
        let destination = format!("refs/heads/{}", target.base);
        let lease = format!("--force-with-lease={destination}:{main}");
        match self.git_target(target, &target.workspace, &["push", "origin", &lease, &format!("{tested_merge}:{destination}")]).await {
            Ok(_) => {
                let pending = state.pending.clone().context("verified push has no pending merge")?;
                self.record_verified(target, state, &pending).await?;
                state.pending = None;
                state.save(&target.state_file).await?;
                Ok(MergeOutcome::Merged)
            }
            Err(error) => {
                let remote = self.git_target(target, &target.workspace, &["ls-remote", "origin", &format!("refs/heads/{}", target.base)]).await?;
                if remote.split_whitespace().next().is_some_and(|sha| sha.eq_ignore_ascii_case(&tested_merge)) {
                    let pending = state.pending.clone().context("accepted push has no pending merge")?;
                    self.record_verified(target, state, &pending).await?;
                    state.pending = None;
                    state.save(&target.state_file).await?;
                    Ok(MergeOutcome::Merged)
                } else {
                    Err(error.into())
                }
            }
        }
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
        if let Err(error) = self.gate().await {
            let reason = format!("fails `moon ci` merged onto main:\n{}", error.report_tail());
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
            || !approved.iter().any(|item| item.number == candidate.number && item.head == sha)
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
        let green = self.gate().await.is_ok();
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
        let _lock = match TargetLock::acquire(&target.lock_file).await? {
            Some(lock) => lock,
            None => return Ok(()),
        };
        let mut state = State::load(&target.state_file).await?;
        if state.pending.as_ref().is_some_and(|pending| !pending.stale && !pending.merge_sha.is_empty()) {
            self.ensure_target_repo(target).await?;
        }
        if let Some(pending) = state.pending.clone() {
            if pending.stale {
                return Ok(());
            }
            if pending.attempts > MAX_RECOVERY_ATTEMPTS {
                return Err(anyhow!("pending merge recovery exceeded its bounded attempts"));
            }
            if !pending.merge_sha.is_empty() {
                let remote_ref = format!("refs/remotes/scarlett/recovery/{}", pending.base);
                let source_ref = format!("+refs/heads/{}:{remote_ref}", pending.base);
                if self.git_target(target, &target.workspace, &["fetch", "origin", &source_ref]).await.is_ok() {
                    let tip = self.git_target(target, &target.workspace, &["rev-parse", "--verify", &format!("{remote_ref}^{{commit}}")]).await?.to_lowercase();
                    if self.git_target(target, &target.workspace, &["merge-base", "--is-ancestor", &pending.merge_sha, &tip]).await.is_ok()
                        && self.merge_parents_match(target, &pending.merge_sha, &pending.base_sha, &pending.head).await?
                    {
                        self.record_verified(target, &mut state, &pending).await?;
                        state.pending = None;
                        state.save(&target.state_file).await?;
                        log(format_args!("{}: recovered verified merge", pending.merge_sha));
                        return Ok(());
                    }
                }
            }
            if !pending.merge_sha.is_empty() {
                return Err(anyhow!("pending publication is not present on the remote base"));
            }
            if pending.attempts >= MAX_RECOVERY_ATTEMPTS {
                return Err(anyhow!("pending merge recovery attempts exhausted"));
            }
        }
        self.validate_project(target, &target.project_name).await?;
        let approved = self.approved_cards(std::slice::from_ref(&target.project_id)).await?;
        if approved.is_empty() {
            return Ok(());
        }
        self.ensure_target_repo(target).await?;
        let remote_ref = format!("refs/heads/{}", target.base);
        let remote_refs = self.git_target(target, &target.workspace, &["ls-remote", "origin", &remote_ref]).await?;
        let live_base = remote_refs.split_whitespace().next().map_or_else(String::new, str::to_lowercase);
        for candidate in approved {
            let number = candidate.number.to_string();
            if state.pending.as_ref().is_some_and(|pending| {
                pending.merge_sha.is_empty()
                    && pending.number == number
                    && pending.base == target.base
                    && !pending.head.eq_ignore_ascii_case(&candidate.head)
            }) {
                if let Some(pending) = state.pending.as_mut() {
                    pending.stale = true;
                }
                state.save(&target.state_file).await?;
                log(format_args!("{}#{number}: pending approval became stale; waiting for operator review", target.repository));
                continue;
            }
            let key = format!("{}#{number}@{}", target.repository, candidate.head);
            if state.refused.get(&key).is_some_and(|reason| !reason.is_empty())
                || state.deferred.get(&key) == Some(&live_base)
            {
                continue;
            }
            let pr: PullRequest = serde_json::from_str(&self.gh_target(target, &target.coordination, &["pr", "view", &number, "-R", &target.repository, "--json", "state,headRefOid,headRefName,baseRefName"]).await?)
                .context("decode current configured pull request")?;
            if !pr.is_current(&candidate, &target.base) {
                continue;
            }
            let outcome = self.merge_one_target(target, &number, &candidate.head, &pr.head_ref_name, &mut state).await?;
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
            MergeOutcome::Merged => log(format_args!("{key}: merged into {}", target.base)),
            MergeOutcome::Conflict(reason) => {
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
            MergeOutcome::Merged => log(format_args!("{key}: merged into main")),
        }
        Ok(())
    }

    pub async fn pass(&self, state: &mut State) -> Result<()> {
        if self.configured {
            for target in &self.targets {
                self.configured_pass(target).await?;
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
        for candidate in approved {
            let number = candidate.number.to_string();
            let key = format!("#{number}@{}", candidate.head);
            if state
                .refused
                .get(&key)
                .is_some_and(|reason| !reason.is_empty())
                || state.deferred.get(&key) == Some(&live_main)
            {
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
            self.ensure_workspace().await?;
            log(format_args!(
                "{key}: approved, merging onto main and running moon ci"
            ));
            let outcome = self
                .merge_one(&number, &candidate.head, &pr.head_ref_name)
                .await?;
            return self
                .handle_outcome(state, key, &number, &candidate.head, outcome)
                .await;
        }
        Ok(())
    }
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
