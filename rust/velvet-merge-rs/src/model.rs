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
    pub fn is_current(&self, candidate: &Candidate) -> bool {
        self.state == "OPEN"
            && self.base_ref_name == "main"
            && self.head_ref_oid.eq_ignore_ascii_case(&candidate.head)
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct State {
    #[serde(default)]
    pub refused: IndexMap<String, String>,
    #[serde(default)]
    pub deferred: IndexMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main: Option<MainHealth>,
    #[serde(flatten)]
    extensions: IndexMap<String, Value>,
}

#[derive(Deserialize, Serialize)]
pub struct MainHealth {
    pub sha: String,
    pub green: bool,
}

impl State {
    pub async fn load(path: &Path) -> Self {
        // Like the original worker, absent or unreadable saved state starts empty.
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
