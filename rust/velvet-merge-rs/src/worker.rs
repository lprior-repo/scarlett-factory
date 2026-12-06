use std::env;
use std::fmt::Arguments;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::{SecondsFormat, Utc};
use tokio::fs;

use crate::model::{Board, Candidate, MainHealth, PullRequest, State};
use crate::process::{self, Failed};

const FACTORY_DEFAULT: &str = "http://127.0.0.1:4111";
const REPOSITORY: &str = "lprior-repo/velvet-ballistics";
// The active and retired boards, in the order the TypeScript worker visits them.
const PROJECTS: [&str; 2] = [
    "25f2524e-439f-4a78-b524-c13801228534",
    "21db83eb-7ae8-4284-a973-e454bb48c0ef",
];
const MAIN_REF: &str = "refs/remotes/origin/main";
const PULL_REF: &str = "refs/automerge/pull";
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);
const GATE_TIMEOUT: Duration = Duration::from_secs(14_400);
#[derive(Debug, thiserror::Error)]
#[error("TypeError: fetch failed")]
pub struct FetchFailure;

pub struct Worker {
    client: reqwest::Client,
    factory: String,
    coordination: PathBuf,
    workspace: PathBuf,
    scratch: PathBuf,
    state_file: PathBuf,
}

enum MergeOutcome {
    Merged,
    Moved(String),
    Conflict(String),
    GateFailed { reason: String, main: String },
}

impl Worker {
    pub fn from_env() -> Result<Self> {
        let home = env::home_dir().context("cannot resolve home directory")?;
        let workspace = home.join("src/isoloated/vb-automerge");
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
        })
    }

    pub async fn load_state(&self) -> State {
        State::load(&self.state_file).await
    }

    async fn approved_cards(&self) -> Result<Vec<Candidate>> {
        let mut approved = Vec::new();
        for project in PROJECTS {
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

    async fn git(&self, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        process::run("git", args, cwd, &self.scratch, COMMAND_TIMEOUT).await
    }

    async fn gh(&self, cwd: &Path, args: &[&str]) -> Result<String, Failed> {
        process::run("gh", args, cwd, &self.scratch, COMMAND_TIMEOUT).await
    }

    async fn gate(&self) -> Result<String, Failed> {
        process::run(
            "moon",
            &["ci"],
            &self.workspace,
            &self.scratch,
            GATE_TIMEOUT,
        )
        .await
    }

    async fn ensure_workspace(&self) -> Result<()> {
        if fs::metadata(self.workspace.join(".git")).await.is_err() {
            self.git(&self.coordination, &["fetch", "origin", "main"])
                .await?;
            let path = self
                .workspace
                .to_str()
                .context("merge workspace is not UTF-8")?;
            self.git(
                &self.coordination,
                &["worktree", "add", "--detach", path, "origin/main"],
            )
            .await?;
            process::run(
                "jj",
                &["git", "init", "--colocate"],
                &self.workspace,
                &self.scratch,
                COMMAND_TIMEOUT,
            )
            .await?;
        }
        let (git_root, jj_root) = tokio::try_join!(
            self.git(&self.workspace, &["rev-parse", "--show-toplevel"]),
            process::run(
                "jj",
                &["root"],
                &self.workspace,
                &self.scratch,
                COMMAND_TIMEOUT
            ),
        )?;
        if Path::new(&git_root) != self.workspace || Path::new(&jj_root) != self.workspace {
            return Err(root_mismatch(&git_root, &jj_root, &self.workspace));
        }
        fs::create_dir_all(&self.scratch)
            .await
            .context("create merge workspace scratch directory")
    }

    async fn checkout_main(&self) -> Result<String> {
        self.git(
            &self.workspace,
            &["checkout", "--detach", "--force", MAIN_REF],
        )
        .await?;
        self.git(&self.workspace, &["clean", "-fdq", "-e", "target/"])
            .await?;
        Ok(self
            .git(&self.workspace, &["rev-parse", "HEAD"])
            .await?
            .to_lowercase())
    }

    async fn merge_one(&self, number: &str, sha: &str, branch: &str) -> Result<MergeOutcome> {
        let main_fetch = format!("+refs/heads/main:{MAIN_REF}");
        let head_fetch = format!("+refs/pull/{number}/head:{PULL_REF}");
        self.git(
            &self.workspace,
            &["fetch", "origin", &main_fetch, &head_fetch],
        )
        .await?;
        let head = self
            .git(
                &self.workspace,
                &["rev-parse", "--verify", &format!("{PULL_REF}^{{commit}}")],
            )
            .await?
            .to_lowercase();
        if head != sha {
            return Ok(MergeOutcome::Moved(head));
        }
        let main = self.checkout_main().await?;
        let message = format!("Merge pull request #{number} from {branch}");
        if let Err(error) = self
            .git(
                &self.workspace,
                &["merge", "--no-ff", "--no-edit", "-m", &message, sha],
            )
            .await
        {
            let reason = format!("conflicts with main:\n{}", error.report_tail());
            self.git(&self.workspace, &["merge", "--abort"])
                .await
                .context("abort conflicted merge")?;
            return Ok(MergeOutcome::Conflict(reason));
        }
        if let Err(error) = self.gate().await {
            let reason = format!("fails `moon ci` merged onto main:\n{}", error.report_tail());
            return Ok(MergeOutcome::GateFailed { reason, main });
        }
        // No force: a concurrent main advance must reject this push.
        self.git(&self.workspace, &["push", "origin", "HEAD:refs/heads/main"])
            .await?;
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
            MergeOutcome::Moved(head) => log(format_args!(
                "{key}: head moved to {} before merging; waits for its review",
                short_sha(&head)
            )),
            MergeOutcome::Merged => log(format_args!("{key}: merged into main")),
        }
        Ok(())
    }

    pub async fn pass(&self, state: &mut State) -> Result<()> {
        let approved = self.approved_cards().await?;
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
            if !pr.is_current(&candidate) {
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
mod error_recording_tests {
    use super::{main_moved_off, root_mismatch, work_items_http_error};
    use std::path::Path;

    #[test]
    fn merge_errors_match_node_recordings() -> Result<(), Box<dyn std::error::Error>> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        for (case, actual) in [
            (
                "merge_http_503",
                work_items_http_error("25f2524e-439f-4a78-b524-c13801228534", 503),
            ),
            (
                "workspace_roots_differ",
                root_mismatch("/tmp/git", "/tmp/jj", Path::new("/tmp/work")),
            ),
            ("main_moved_off", main_moved_off("abcdef0123456789")),
        ] {
            let expected = cases[case]["message"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("recorded message"))?;
            assert_eq!(actual.to_string(), expected);
        }
        Ok(())
    }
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
        };
        let error =
            worker.approved_cards().await.err().ok_or_else(|| {
                std::io::Error::other("refused connection unexpectedly succeeded")
            })?;
        let failure = error
            .downcast_ref::<super::FetchFailure>()
            .ok_or_else(|| std::io::Error::other("connection error was not mapped"))?;
        assert_eq!(failure.to_string(), "TypeError: fetch failed");
        Ok(())
    }
}
