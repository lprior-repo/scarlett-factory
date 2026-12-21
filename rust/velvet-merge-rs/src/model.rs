use std::path::Path;

use anyhow::{Context, Result, anyhow};
use indexmap::IndexMap;
use review_approval_rs::port::approves_current_head;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::fs;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub work_items: Vec<Card>,
}

#[derive(Deserialize)]
pub struct Card {
    stages: Vec<String>,
    metadata: Option<Review>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    open_pull_request_number: Option<f64>,
    pull_request_head_sha: Option<String>,
    review_verdict: Option<String>,
    reviewed_head_sha: Option<String>,
    reviewed_pull_request_number: Option<f64>,
}

pub struct Candidate {
    pub number: f64,
    pub head: String,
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

    pub async fn load(path: &Path) -> Self {
        if let Ok(bytes) = fs::read(path).await
            && let Ok(state) = serde_json::from_slice(&bytes)
        {
            return state;
        }
        Self::default()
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
        fs::write(path, contents).await.context("write merge state")
    }
}
