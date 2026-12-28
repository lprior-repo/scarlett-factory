//! Local-only review lane for every open merge request in a GitLab.com group.
//! The worker runs inside this process: no Python, no `glab`, no script path.
//! Only the service operator can enable it, and the state directory is locked
//! so two passes never publish against the same repository at once.
mod api;
mod diff;
mod fragment;
mod model;
mod notes;

use std::collections::HashMap;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Context;
use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
use scarlett_runtime::dispatcher::pause::DispatchPause;
use tokio::sync::watch;

const INTERVAL: Duration = Duration::from_secs(300);
const PASS_LIMIT: Duration = Duration::from_secs(7200);
/// One merge request's reads, model calls and note write.
const MR_LIMIT: Duration = Duration::from_secs(600);
/// First retry delay; later attempts double it.
const RETRY_BASE: Duration = Duration::from_millis(250);
const RETRY_ATTEMPTS: u32 = 3;
/// How long a failed merge request is left alone, unless its head changes.
const FAILURE_BACKOFF: Duration = Duration::from_secs(900);

pub(crate) struct Worker {
    pub(crate) group: String,
    author: std::num::NonZeroU64,
    state: PathBuf,
    failures: std::sync::Mutex<HashMap<(u64, u64), (String, Instant)>>,
}

#[derive(Default)]
struct Report {
    current: usize,
    published: usize,
    deferred: usize,
    failed: usize,
}

enum Outcome {
    Current,
    Published,
}

/// Exclusive advisory lock over the state directory, held for one pass.
struct PassLock {
    _file: std::fs::File,
}

/// Sleeps for `delay`, returning `true` as soon as the worker is asked to stop.
async fn wait(stop: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    tokio::select! {
        biased;
        _ = stop.wait_for(|done| *done) => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

pub(crate) fn covers(group: Option<&str>, host: &str, slug: &str) -> bool {
    let Some(group) = group else { return false };
    host.eq_ignore_ascii_case("gitlab.com")
        && slug
            .get(..group.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(group))
        && slug.as_bytes().get(group.len()) == Some(&b'/')
}

impl Worker {
    pub(crate) fn load(offline: bool) -> anyhow::Result<Option<Self>> {
        if offline || crate::launch_environment::var("SCARLETT_DEPLOYMENT_ID").is_some() {
            return Ok(None);
        }
        Self::parse(|name| std::env::var(name).ok())
    }

    fn parse(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Option<Self>> {
        match get("SCARLETT_GITLAB_GROUP_REVIEW_ENABLED").as_deref() {
            None | Some("0" | "false") => return Ok(None),
            Some("1" | "true") => {}
            _ => anyhow::bail!("invalid SCARLETT_GITLAB_GROUP_REVIEW_ENABLED"),
        }
        let required = |name: &str| get(name).ok_or_else(|| anyhow::anyhow!("missing {name}"));
        let group = required("SCARLETT_GITLAB_GROUP_REVIEW_GROUP")?;
        anyhow::ensure!(
            group.split('/').all(|part| !part.is_empty()
                && !part.starts_with(['.', '-'])
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))),
            "invalid GitLab group"
        );
        let state = PathBuf::from(required("SCARLETT_GITLAB_GROUP_REVIEW_STATE_DIR")?);
        anyhow::ensure!(state.is_absolute(), "review state dir must be absolute");
        Ok(Some(Self {
            group,
            author: required("SCARLETT_GITLAB_GROUP_REVIEW_AUTHOR_ID")?.parse()?,
            state,
            failures: std::sync::Mutex::new(HashMap::new()),
        }))
    }

    async fn pass(&self) -> anyhow::Result<Report> {
        let _lock = match self.lock()? {
            Some(lock) => lock,
            None => {
                tracing::info!(group = %self.group, "review state locked by another pass");
                return Ok(Report::default());
            }
        };
        let client = api::Client::new()?;
        self.retry(|| client.authenticate(self.author.get()))
            .await?;
        let inventory = self.retry(|| client.inventory(&self.group)).await?;
        let mut report = Report::default();
        for (project, iid, head) in inventory {
            if !self.ready(project, iid, &head) {
                report.deferred += 1;
                continue;
            }
            match self.review(&client, project, iid, &head).await {
                Ok(Outcome::Current) => report.current += 1,
                Ok(Outcome::Published) => report.published += 1,
                Err(error) if error.is::<api::Throttled>() => {
                    // A 429 starts a host cooldown; the remaining inventory
                    // would only fail locally, so stop this pass.
                    tracing::info!(project, iid, %error, "stopping review pass after rate limit");
                    return Err(error);
                }
                Err(error) => {
                    report.failed += 1;
                    self.defer(project, iid, &head);
                    tracing::warn!(project, iid, %error, "GitLab merge request review failed");
                }
            }
        }
        Ok(report)
    }

    /// Review one merge request, retrying transient failures with backoff.
    async fn review(
        &self,
        client: &api::Client,
        project: u64,
        iid: u64,
        head: &str,
    ) -> anyhow::Result<Outcome> {
        let mut delay = RETRY_BASE;
        let mut attempt = 0_u32;
        loop {
            let result =
                tokio::time::timeout(MR_LIMIT, self.attempt(client, project, iid, head)).await;
            match result {
                Ok(Ok(outcome)) => return Ok(outcome),
                Ok(Err(error)) if error.is::<api::Throttled>() => return Err(error),
                Ok(Err(error)) if attempt + 1 >= RETRY_ATTEMPTS => return Err(error),
                Err(_) if attempt + 1 >= RETRY_ATTEMPTS => {
                    anyhow::bail!("merge request review timed out")
                }
                Ok(Err(error)) => tracing::debug!(project, iid, %error, "retrying merge request"),
                Err(_) => tracing::debug!(project, iid, "retrying timed out merge request"),
            }
            attempt += 1;
            tokio::time::sleep(delay).await;
            delay = delay.saturating_mul(2).min(FAILURE_BACKOFF);
        }
    }

    async fn attempt(
        &self,
        client: &api::Client,
        project: u64,
        iid: u64,
        head: &str,
    ) -> anyhow::Result<Outcome> {
        let (base, count) = client.revision(&self.group, project, iid, head).await?;
        if notes::current(client, self.author.get(), project, iid, &base, head).await? {
            return Ok(Outcome::Current);
        }
        let raw = client.raw(project, iid).await?;
        let (live_base, live_count) = client.revision(&self.group, project, iid, head).await?;
        anyhow::ensure!(
            live_base == base && live_count == count,
            "merge request changed while reading its diff"
        );
        let (batches, binaries) = diff::parse(&raw, count)?;
        let findings = model::review(batches, &self.state).await?;
        notes::publish(
            client,
            &self.group,
            self.author.get(),
            project,
            iid,
            &base,
            head,
            count,
            binaries,
            &findings,
        )
        .await?;
        Ok(Outcome::Published)
    }

    /// Retry a read-only operation that may fail transiently.
    async fn retry<T, F, Fut>(&self, mut operation: F) -> anyhow::Result<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>>,
    {
        let mut delay = RETRY_BASE;
        let mut attempt = 0_u32;
        loop {
            match operation().await {
                Ok(value) => return Ok(value),
                Err(error) if error.is::<api::Throttled>() => return Err(error),
                Err(error) if attempt + 1 >= RETRY_ATTEMPTS => return Err(error),
                Err(error) => {
                    tracing::debug!(%error, "retrying GitLab request");
                    tokio::time::sleep(delay).await;
                    delay = delay.saturating_mul(2).min(FAILURE_BACKOFF);
                    attempt += 1;
                }
            }
        }
    }

    /// Whether this merge request may be reviewed now.
    fn ready(&self, project: u64, iid: u64, head: &str) -> bool {
        let Ok(mut failures) = self.failures.lock() else {
            return false;
        };
        match failures.get(&(project, iid)) {
            Some((failed, at)) if failed == head && at.elapsed() < FAILURE_BACKOFF => false,
            Some(_) => {
                failures.remove(&(project, iid));
                true
            }
            None => true,
        }
    }

    fn defer(&self, project: u64, iid: u64, head: &str) {
        let Ok(mut failures) = self.failures.lock() else {
            return;
        };
        if failures.len() < 4096 {
            failures.insert((project, iid), (head.to_owned(), Instant::now()));
        }
    }

    /// Take the state directory lock, or report that another pass holds it.
    fn lock(&self) -> anyhow::Result<Option<PassLock>> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.state)?;
        let metadata = std::fs::symlink_metadata(&self.state)?;
        anyhow::ensure!(
            metadata.is_dir()
                && metadata.uid() == rustix::process::geteuid().as_raw()
                && metadata.mode() & 0o077 == 0,
            "review state must be a private directory"
        );
        if metadata.mode() & 0o700 != 0o700 {
            std::fs::set_permissions(&self.state, std::fs::Permissions::from_mode(0o700))?;
        }
        let descriptor = open(
            self.state.join("lock"),
            OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_bits_truncate(0o600),
        )
        .context("cannot open review state lock")?;
        let locked = match flock(&descriptor, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => true,
            Err(rustix::io::Errno::AGAIN) => false,
            Err(error) => return Err(anyhow::Error::new(error).context("cannot lock review state")),
        };
        let file = std::fs::File::from(descriptor);
        let stat = rustix::fs::fstat(&file).context("cannot inspect review state lock")?;
        anyhow::ensure!(
            rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::RegularFile
                && stat.st_uid == rustix::process::geteuid().as_raw()
                && stat.st_mode & 0o077 == 0,
            "review state lock is unsafe"
        );
        Ok(locked.then_some(PassLock { _file: file }))
    }

    pub(crate) async fn run(self, pause: DispatchPause, mut stop: watch::Receiver<bool>) -> u64 {
        let mut completed = 0_u64;
        tracing::info!(group = %self.group, "GitLab group reviews enabled");
        loop {
            if wait(&mut stop, INTERVAL).await {
                return completed;
            }
            if pause.refresh().await || *stop.borrow() {
                continue;
            }
            tracing::info!(group = %self.group, "starting GitLab group review");
            let result = tokio::select! {
                biased;
                _ = stop.wait_for(|done| *done) => return completed,
                result = tokio::time::timeout(PASS_LIMIT, self.pass()) => result,
            };
            match result {
                Ok(Ok(report)) => {
                    completed = completed.saturating_add(1);
                    tracing::info!(
                        current = report.current,
                        published = report.published,
                        deferred = report.deferred,
                        failed = report.failed,
                        "GitLab group review pass complete"
                    );
                }
                Ok(Err(error)) => tracing::warn!(%error, "GitLab group review interrupted"),
                Err(_) => tracing::warn!("GitLab group review pass timed out"),
            }
        }
    }
}
