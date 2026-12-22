use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use indexmap::IndexMap;
use review_approval_rs::port::approves_current_head;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::fs;
use tokio::io::AsyncWriteExt;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub work_items: Vec<Card>,
}

#[derive(Deserialize)]
pub struct Card {
    stages: Vec<String>,
    metadata: Option<Review>,
    /// The latest session the Factory started on this card for each board role.
    #[serde(default)]
    sessions: Value,
    #[serde(default, rename = "stageHistory")]
    stage_history: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    open_pull_request_number: Option<f64>,
    pull_request_head_sha: Option<String>,
    review_verdict: Option<String>,
    reviewed_head_sha: Option<String>,
    reviewed_pull_request_number: Option<f64>,
    /// Who recorded the verdict, as one object that repeats the verdict, head and
    /// pull request it belongs to. Kept loose so that one malformed card reads
    /// as "no identity" instead of failing the whole board.
    #[serde(default)]
    reviewer: Value,
}

pub struct Candidate {
    pub number: f64,
    pub head: String,
    pub reviewer: Reviewer,
}

/// How the recorded reviewer relates to the sessions that worked on the card,
/// from the most to the least trustworthy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reviewer {
    /// The card's own review session, and none of its authors.
    Independent,
    /// No identity came with this verdict, or it cannot be placed on the card.
    Unknown,
    Author,
    /// Another card for the same head carries a different verdict.
    Disputed,
}

const REVIEW_ROLE: &str = "review";
const REVIEW_STAGES: [&str; 2] = ["pr-review", "review"];
const APPROVE: &str = "approve";

fn identities<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Vec<&'a str> {
    values
        .into_iter()
        .filter_map(|value| value?.as_str().map(str::trim))
        .filter(|value| !value.is_empty())
        .collect()
}

fn known(ids: &[&str], id: &str) -> bool {
    ids.iter().any(|known| known.eq_ignore_ascii_case(id))
}

/// Whether the identity was recorded with the approval of exactly this head. A
/// metadata update keeps the keys it does not name, so an identity can outlive
/// its verdict.
fn belongs_to_approval(reviewer: &Value, number: f64, head: &str) -> bool {
    let text = |field: &str| reviewer.get(field).and_then(Value::as_str);
    text("verdict") == Some(APPROVE)
        && text("headSha").is_some_and(|reviewed| reviewed.eq_ignore_ascii_case(head))
        && reviewer.get("pullRequestNumber").and_then(Value::as_f64) == Some(number)
}

/// Every session outside the review role counts as an author: a reviewer that
/// also planned or built the change is not independent of it. A role that runs
/// again replaces its session, but the stage history still names the run that
/// finished each stage.
fn classify_reviewer(reviewer: &Value, number: f64, head: &str, sessions: &Value, history: &Value) -> Reviewer {
    if !belongs_to_approval(reviewer, number, head) {
        return Reviewer::Unknown;
    }
    let role_ids = |review: bool| {
        identities(
            sessions
                .as_object()
                .into_iter()
                .flatten()
                .filter(move |(role, _)| (role.as_str() == REVIEW_ROLE) == review)
                .flat_map(|(_, session)| [session.get("sessionId"), session.get("threadId")]),
        )
    };
    let mut authors = role_ids(false);
    authors.extend(
        history
            .as_array()
            .into_iter()
            .flatten()
            .filter(|visit| visit.get("stage").and_then(Value::as_str).is_some_and(|stage| !REVIEW_STAGES.contains(&stage)))
            .filter_map(|visit| visit.get("exitedBy")?.as_str()?.strip_prefix("agent:")),
    );
    let reviewers = role_ids(true);
    let session = identities([reviewer.get("sessionId"), reviewer.get("threadId")]);
    let run = identities([reviewer.get("bindingId")]);
    if session.iter().chain(&run).any(|id| known(&authors, id)) {
        Reviewer::Author
    } else if !session.is_empty() && !authors.is_empty() && session.iter().all(|id| known(&reviewers, id)) {
        Reviewer::Independent
    } else {
        Reviewer::Unknown
    }
}

/// What one card says about one pull request head.
pub enum Verdict {
    Approves(Candidate),
    /// Without a head, the card disagrees with every head of the pull request.
    Disagrees { number: f64, head: Option<String> },
}

impl Card {
    pub fn into_verdict(self) -> Result<Option<Verdict>> {
        let Some(review) = self.metadata else {
            return Ok(None);
        };
        // A rejection that does not say what it is about concerns the card's own
        // pull request.
        if let (Some(verdict), Some(number)) =
            (&review.review_verdict, review.reviewed_pull_request_number.or(review.open_pull_request_number))
            && !verdict.is_empty()
            && verdict != APPROVE
        {
            let closed = self.stages.iter().any(|stage| matches!(stage.as_str(), "done" | "canceled"));
            let head = [review.reviewed_head_sha, review.pull_request_head_sha]
                .into_iter()
                .flatten()
                .find(|head| !head.is_empty())
                .map(|head| head.to_lowercase());
            return Ok((!closed).then_some(Verdict::Disagrees { number, head }));
        }
        let (Some(number), Some(head)) = (
            review.open_pull_request_number,
            review.pull_request_head_sha,
        ) else {
            return Ok(None);
        };
        let reviewer = classify_reviewer(&review.reviewer, number, &head, &self.sessions, &self.stage_history);
        let approved = approves_current_head(
            review.review_verdict,
            Some(number),
            review.reviewed_pull_request_number,
            review.reviewed_head_sha,
            Some(head.clone()),
            self.stages,
        )
        .map_err(|reason| anyhow!(reason))?;
        Ok(approved.then(|| Verdict::Approves(Candidate {
            number,
            head: head.to_lowercase(),
            reviewer,
        })))
    }
}

/// One candidate per approved head. Several cards can follow the same pull
/// request; the least trustworthy of their verdicts counts.
pub fn agreed_candidates(verdicts: Vec<Verdict>) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut disagreements = Vec::new();
    for verdict in verdicts {
        match verdict {
            Verdict::Disagrees { number, head } => disagreements.push((number, head)),
            Verdict::Approves(next) => {
                match candidates.iter_mut().find(|seen| seen.number == next.number && seen.head == next.head) {
                    Some(seen) => seen.reviewer = seen.reviewer.max(next.reviewer),
                    None => candidates.push(next),
                }
            }
        }
    }
    for candidate in &mut candidates {
        if disagreements.iter().any(|(number, head)| *number == candidate.number && head.as_ref().is_none_or(|head| *head == candidate.head)) {
            candidate.reviewer = Reviewer::Disputed;
        }
    }
    candidates
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    state: String,
    head_ref_oid: String,
    pub head_ref_name: String,
    base_ref_name: String,
}

impl PullRequest {
    pub fn is_current(&self, candidate: &Candidate, base: &str) -> bool {
        self.state == "OPEN"
            && self.base_ref_name == base
            && self.head_ref_oid.eq_ignore_ascii_case(&candidate.head)
    }
}

const MAX_VERIFIED_MERGES: usize = 4096;

#[derive(Default, Deserialize, Serialize)]
pub struct State {
    #[serde(default)]
    pub refused: IndexMap<String, String>,
    #[serde(default)]
    pub deferred: IndexMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<MainHealth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingMerge>,
    /// Approvals that were attempted but neither merged nor judged, by key.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub retries: IndexMap<String, Retry>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub verified_merges: IndexMap<String, VerifiedMerge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_merges_through: Option<String>,
    #[serde(flatten)]
    extensions: IndexMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PendingMerge {
    pub number: String,
    pub head: String,
    pub base: String,
    pub base_sha: String,
    pub merge_sha: String,
    pub attempts: u8,
    #[serde(default)]
    pub stale: bool,
}

const FREE_ATTEMPTS: u8 = 3;
const FIRST_WAIT_MINUTES: i64 = 15;
const LONGEST_WAIT_MINUTES: i64 = 120;

/// Unfinished attempts to merge one head onto one base commit.
#[derive(Deserialize, Serialize)]
pub struct Retry {
    pub base_sha: String,
    pub attempts: u8,
    /// Set once the free attempts are used up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
}

pub struct Wait {
    pub attempts: u8,
    pub until: String,
    /// The wait was decided just now and is not saved yet.
    pub scheduled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct VerifiedMerge {
    pub merge_sha: String,
    pub lane_key: String,
    pub project_id: String,
    pub owner_id: String,
    pub target: String,
    pub base: String,
    pub base_sha: String,
    pub pull_request: String,
    pub head_sha: String,
    pub verified_at: String,
}

#[derive(Deserialize, Serialize)]
pub struct MainHealth {
    pub sha: String,
    pub green: bool,
}

impl State {
    /// Whether the next attempt at `key` has to wait. The first attempts on a
    /// base are free; after that each one waits longer, up to a limit, so that
    /// merging resumes by itself once the cause is fixed.
    pub fn retry_wait(&mut self, key: &str, base_sha: &str, now: DateTime<Utc>) -> Option<Wait> {
        let retry = self.retries.get_mut(key).filter(|retry| retry.base_sha == base_sha && retry.attempts >= FREE_ATTEMPTS)?;
        if let Some(until) = &retry.not_before {
            // An unreadable time, or one that a clock change put out of reach, is due.
            let left = DateTime::parse_from_rfc3339(until).ok()?.to_utc() - now;
            return (left > TimeDelta::zero() && left <= TimeDelta::minutes(LONGEST_WAIT_MINUTES))
                .then(|| Wait { attempts: retry.attempts, until: until.clone(), scheduled: false });
        }
        let doublings = u32::from(retry.attempts.saturating_sub(FREE_ATTEMPTS));
        let minutes = 2_i64.saturating_pow(doublings).saturating_mul(FIRST_WAIT_MINUTES).min(LONGEST_WAIT_MINUTES);
        let until = (now + TimeDelta::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true);
        retry.not_before = Some(until.clone());
        Some(Wait { attempts: retry.attempts, until, scheduled: true })
    }

    /// Counts an attempt before it starts, so that a crash still counts.
    pub fn begin_attempt(&mut self, key: &str, base_sha: &str) -> u8 {
        let before = self.retries.get(key).filter(|retry| retry.base_sha == base_sha).map_or(0, |retry| retry.attempts);
        let attempts = before.saturating_add(1);
        self.retries.insert(key.to_owned(), Retry { base_sha: base_sha.to_owned(), attempts, not_before: None });
        attempts
    }

    /// The attempt at `key` came to a conclusion.
    pub fn settle(&mut self, key: &str) {
        self.pending = None;
        self.retries.shift_remove(key);
    }

    pub fn record_verified_merge(&mut self, receipt: VerifiedMerge) {
        let key = receipt.merge_sha.to_lowercase();
        self.verified_merges.insert(key, receipt);
        while self.verified_merges.len() > MAX_VERIFIED_MERGES {
            let oldest = self
                .verified_merges
                .iter()
                .min_by_key(|(_, receipt)| receipt.verified_at.as_str())
                .map(|(sha, _)| sha.clone());
            if let Some(sha) = oldest {
                if let Some(evicted) = self.verified_merges.shift_remove(&sha) {
                    if self.verified_merges_through.as_deref().is_none_or(|covered| evicted.verified_at.as_str() > covered) {
                        self.verified_merges_through = Some(evicted.verified_at);
                    }
                }
            } else {
                break;
            }
        }
    }

    pub async fn load(path: &Path) -> Result<Self> {
        reject_state_symlink(path).await?;
        match fs::read(path).await {
            Ok(bytes) => serde_json::from_slice(&bytes).context("decode merge state"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).context("read merge state"),
        }
    }

    pub async fn save(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .context("state file has no parent directory")?;
        fs::create_dir_all(parent)
            .await
            .context("create state directory")?;
        let mut contents = serde_json::to_vec_pretty(self)?;
        contents.push(b'\n');
        write_state_atomically(path, parent, &contents).await
    }
}

async fn reject_state_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(anyhow::anyhow!("merge state file must not be a symlink")),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("inspect merge state file"),
    }
}

static STATE_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

async fn create_temporary_state(path: &Path) -> Result<(std::path::PathBuf, fs::File)> {
    let name = path.file_name().context("state file has no file name")?.to_string_lossy();
    for _ in 0..16 {
        let sequence = STATE_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), sequence));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .await
        {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("create temporary merge state"),
        }
    }
    Err(anyhow::anyhow!("could not allocate a unique temporary merge state path"))
}

async fn write_state_atomically(
    path: &Path,
    parent: &Path,
    contents: &[u8],
) -> Result<()> {
    let (temp, mut file) = create_temporary_state(path).await?;
    if let Err(error) = reject_state_symlink(path).await {
        drop(file);
        let _ = fs::remove_file(&temp).await;
        return Err(error);
    }
    if let Err(error) = file.write_all(contents).await {
        drop(file);
        let _ = fs::remove_file(&temp).await;
        return Err(error).context("write temporary merge state");
    }
    if let Err(error) = file.sync_all().await {
        drop(file);
        let _ = fs::remove_file(&temp).await;
        return Err(error).context("sync temporary merge state");
    }
    drop(file);
    if let Err(error) = reject_state_symlink(path).await {
        let _ = fs::remove_file(&temp).await;
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path).await {
        let _ = fs::remove_file(&temp).await;
        return Err(error).context("replace merge state");
    }
    fs::File::open(parent)
        .await
        .context("open merge state directory")?
        .sync_all()
        .await
        .context("sync merge state directory")?;
    Ok(())
}

#[cfg(test)]
mod retry_tests {
    use super::State;
    use chrono::{TimeDelta, Utc};

    #[test]
    fn waits_grow_to_a_limit_and_restart_on_a_new_base() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = State::default();
        let mut now = Utc::now();
        for attempt in 1..=3 {
            assert!(state.retry_wait("key", "base", now).is_none(), "attempt {attempt} is free");
            assert_eq!(state.begin_attempt("key", "base"), attempt);
        }
        for minutes in [15, 30, 60, 120, 120] {
            assert!(state.retry_wait("key", "base", now).is_some_and(|wait| wait.scheduled));
            assert!(state.retry_wait("key", "base", now + TimeDelta::minutes(minutes - 1)).is_some_and(|wait| !wait.scheduled));
            now += TimeDelta::minutes(minutes);
            assert!(state.retry_wait("key", "base", now).is_none(), "due after {minutes} minutes");
            state.begin_attempt("key", "base");
        }
        assert!(state.retry_wait("key", "moved", now).is_none());
        assert_eq!(state.begin_attempt("key", "moved"), 1);
        Ok(())
    }

    #[test]
    fn unreachable_or_unreadable_retry_times_are_due() -> Result<(), Box<dyn std::error::Error>> {
        for not_before in ["2999-01-01T00:00:00.000Z", "tomorrow"] {
            let saved = serde_json::json!({"retries": {"key": {"base_sha": "base", "attempts": 255, "not_before": not_before}}});
            let mut state: State = serde_json::from_value(saved)?;
            assert!(state.retry_wait("key", "base", Utc::now()).is_none(), "{not_before}");
            assert_eq!(state.begin_attempt("key", "base"), 255);
        }
        Ok(())
    }
}

#[cfg(test)]
mod state_persistence_tests {
    use super::State;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn test_dir() -> Result<PathBuf, Box<dyn std::error::Error>> {
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "velvet-merge-state-{}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(path)
    }

    #[tokio::test]
    async fn missing_state_is_empty_but_malformed_state_fails_closed() -> Result<(), Box<dyn std::error::Error>> {
        let directory = test_dir()?;
        let path = directory.join("state.json");
        assert!(State::load(&path).await?.pending.is_none());
        std::fs::write(&path, b"{ malformed")?;
        assert!(State::load(&path).await.is_err());
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[tokio::test]
    async fn failed_atomic_replace_preserves_existing_state() -> Result<(), Box<dyn std::error::Error>> {
        let directory = test_dir()?;
        let path = directory.join("state.json");
        let previous = br#"{"pending":{"number":"7","head":"old","base":"main","base_sha":"base","merge_sha":"","attempts":1,"stale":false}}"#;
        std::fs::write(&path, previous)?;
        let target_directory = directory.join("replacement-directory");
        std::fs::create_dir(&target_directory)?;
        std::fs::write(target_directory.join("keep"), b"original")?;
        let state = State::default();
        assert!(state.save(&target_directory).await.is_err());
        assert_eq!(std::fs::read(target_directory.join("keep"))?, b"original");
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_state_symlinks_on_load_and_save() -> Result<(), Box<dyn std::error::Error>> {
        let directory = test_dir()?;
        let target = directory.join("outside.json");
        let path = directory.join("state.json");
        std::fs::write(&target, b"{}")?;
        std::os::unix::fs::symlink(&target, &path)?;
        assert!(State::load(&path).await.is_err());
        assert!(State::default().save(&path).await.is_err());
        assert_eq!(std::fs::read(&target)?, b"{}");
        let dangling = directory.join("dangling.json");
        std::os::unix::fs::symlink(directory.join("absent.json"), &dangling)?;
        assert!(State::load(&dangling).await.is_err());
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[tokio::test]
    async fn atomic_save_replaces_state_with_a_complete_document() -> Result<(), Box<dyn std::error::Error>> {
        let directory = test_dir()?;
        let path = directory.join("nested/state.json");
        let mut state = State::default();
        state.refused.insert("#7@head".to_owned(), "conflict".to_owned());
        state.save(&path).await?;
        let loaded = State::load(&path).await?;
        assert_eq!(loaded.refused.get("#7@head").map(String::as_str), Some("conflict"));
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }
}
