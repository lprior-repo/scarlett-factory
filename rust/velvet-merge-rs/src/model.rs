use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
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
    /// Sessions the Factory started on this card, by board role.
    #[serde(default)]
    sessions: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    open_pull_request_number: Option<f64>,
    pull_request_head_sha: Option<String>,
    review_verdict: Option<String>,
    reviewed_head_sha: Option<String>,
    reviewed_pull_request_number: Option<f64>,
    /// Who recorded the verdict. Kept loose so that one malformed card reads as
    /// "no identity" instead of failing the whole board.
    #[serde(default)]
    reviewer_session_id: Value,
    #[serde(default)]
    reviewer_thread_id: Value,
}

pub struct Candidate {
    pub number: f64,
    pub head: String,
    pub reviewer: Reviewer,
}

/// How the recorded reviewer relates to the sessions that worked on the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reviewer {
    Independent,
    Author,
    /// The verdict names no reviewer, or the card names no author.
    Unknown,
}

const REVIEW_ROLE: &str = "review";

fn identities<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Vec<&'a str> {
    values
        .into_iter()
        .filter_map(|value| value?.as_str().map(str::trim))
        .filter(|value| !value.is_empty())
        .collect()
}

/// Every session outside the review role counts as an author: a reviewer that
/// also planned or built the change is not independent of it.
fn classify_reviewer(session: &Value, thread: &Value, sessions: &Value) -> Reviewer {
    let reviewer = identities([Some(session), Some(thread)]);
    let authors = identities(
        sessions
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(role, _)| role.as_str() != REVIEW_ROLE)
            .flat_map(|(_, session)| [session.get("sessionId"), session.get("threadId")]),
    );
    if reviewer.is_empty() || authors.is_empty() {
        Reviewer::Unknown
    } else if reviewer.iter().any(|id| authors.iter().any(|author| author.eq_ignore_ascii_case(id))) {
        Reviewer::Author
    } else {
        Reviewer::Independent
    }
}

impl Card {
    pub fn into_candidate(self) -> Result<Option<Candidate>> {
        let Some(review) = self.metadata else {
            return Ok(None);
        };
        let (Some(number), Some(head)) = (
            review.open_pull_request_number,
            review.pull_request_head_sha,
        ) else {
            return Ok(None);
        };
        let reviewer = classify_reviewer(
            &review.reviewer_session_id,
            &review.reviewer_thread_id,
            &self.sessions,
        );
        let approved = approves_current_head(
            review.review_verdict,
            Some(number),
            review.reviewed_pull_request_number,
            review.reviewed_head_sha,
            Some(head.clone()),
            self.stages,
        )
        .map_err(|reason| anyhow!(reason))?;
        Ok(approved.then(|| Candidate {
            number,
            head: head.to_lowercase(),
            reviewer,
        }))
    }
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
