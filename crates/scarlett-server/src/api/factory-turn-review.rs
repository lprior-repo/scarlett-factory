use std::time::Duration;

use scarlett_runtime::pg::factory_review_verdict::{
    ReviewVerdict, ReviewVerdictRequest, record_review_verdict,
};
use scarlett_runtime::run_start::checkout::{Checkout, ReviewChange, validate_revision};
use scarlett_runtime::run_start::session::RunBinding;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_feed_events::Feed;
use super::github_collaborator::{GithubTokenAuth, PullRequest};

pub(super) const SKILL: &str = "factory-review";
pub(super) const SOURCE: &str = "factory_review_source";
pub(super) const VERDICT: &str = "factory_record_review_verdict";

const OPEN_ATTEMPTS: u32 = 3;

pub(super) async fn open_pull_request(
    checkout: &Checkout,
    card: &str,
    branch: &str,
    commit: &str,
    message: &str,
) -> Result<Option<PullRequest>, String> {
    let (Some(base), Some(slug)) = (
        checkout.base_branch(),
        checkout.remote_url().and_then(github_slug),
    ) else {
        return Ok(None);
    };
    let token = checkout
        .remote_token()?
        .ok_or("the repository has no GitHub credential")?;
    let auth = GithubTokenAuth::new(token, None).map_err(|error| error.to_string())?;
    let access = auth.write_access();
    let (title, payload) = pull_request_payload(card, branch, base, message);
    for attempt in 1..=OPEN_ATTEMPTS {
        if let Some(pull) = access.create_pull(slug, &payload, commit).await {
            return Ok(Some(pull));
        }
        if let Some(pull) = access.existing_pull(slug, branch, base, commit).await {
            return Ok(Some(pull));
        }
        tracing::warn!(attempt, %title, "pull request could not be opened");
        if attempt < OPEN_ATTEMPTS {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    Err("GitHub did not open the pull request".to_owned())
}

fn github_slug(remote: &str) -> Option<&str> {
    let path = remote.strip_prefix("https://github.com/")?;
    Some(path.strip_suffix(".git").unwrap_or(path))
}

fn pull_request_payload<'a>(
    card: &str,
    branch: &str,
    base: &str,
    message: &'a str,
) -> (&'a str, Value) {
    let (title, details) = message
        .trim()
        .split_once('\n')
        .unwrap_or((message.trim(), ""));
    let details = details.trim();
    let origin = format!(
        "Opened by Scarlett for card {card}. The independent verifier ran this change's tests before it was pushed."
    );
    let body = if details.is_empty() {
        origin
    } else {
        format!("{details}\n\n{origin}")
    };
    (
        title,
        json!({"title":title.trim(),"body":body,"head":branch,"base":base}),
    )
}

pub(super) async fn pull_request_head(
    pool: &PgPool,
    binding: &RunBinding,
) -> Result<Option<String>, sqlx::Error> {
    let head = sqlx::query_scalar::<_, Option<String>>(
        "SELECT b.metadata->>'pullRequestHeadSha'
         FROM factory_run_bindings r JOIN factory_board_items b
           ON b.org_id = r.org_id AND b.factory_project_id = r.factory_project_id
             AND b.id::text = r.work_item_id
         WHERE r.id::text = $1 AND r.org_id = 'local' AND r.status = 'active'",
    )
    .bind(&binding.id)
    .fetch_optional(pool)
    .await?;
    Ok(head
        .flatten()
        .filter(|head| validate_revision(head).is_ok()))
}

pub(super) struct ReviewTools {
    pool: PgPool,
    binding: RunBinding,
    project: String,
    card: String,
    offered: Vec<String>,
    change: ReviewChange,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdict<'a> {
    verdict: &'a str,
    #[serde(rename = "reviewedHeadSha")]
    reviewed_head_sha: &'a str,
}

impl ReviewTools {
    pub(super) async fn prepare(
        pool: &PgPool,
        binding: &RunBinding,
        checkout: &Checkout,
    ) -> Result<Option<Self>, String> {
        let granted = sqlx::query_as::<_, (String, String, Value)>(
            "SELECT b.factory_project_id, b.id::text, COALESCE(p.tools, '[]'::jsonb)
             FROM factory_run_bindings r
             JOIN factory_board_items b
               ON b.org_id = r.org_id AND b.factory_project_id = r.factory_project_id
                 AND b.id::text = r.work_item_id
             JOIN factory_board_phases p
               ON p.org_id = b.org_id AND p.factory_project_id = b.factory_project_id
                 AND p.board_key = b.board AND b.stages = jsonb_build_array(p.phase_key)
             WHERE r.org_id = 'local' AND r.status = 'active' AND r.id::text = $1
               AND r.thread_id = $2 AND r.session_id = $3 AND r.resource_id = $4
               AND p.kind = 'working' AND p.runner->>'context' = r.role
               AND b.metadata->>'pullRequestHeadSha' = $5",
        )
        .bind(&binding.id)
        .bind(&binding.thread_id)
        .bind(&binding.session_id)
        .bind(&binding.resource_id)
        .bind(checkout.observed_parent())
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
        let Some((project, card, tools)) = granted else {
            return Ok(None);
        };
        let offered: Vec<String> = [SOURCE, VERDICT]
            .into_iter()
            .filter(|name| {
                tools
                    .as_array()
                    .is_some_and(|tools| tools.iter().any(|tool| tool == name))
            })
            .map(str::to_owned)
            .collect();
        if offered.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            pool: pool.clone(),
            binding: binding.clone(),
            project,
            card,
            offered,
            change: checkout.review_change()?,
        }))
    }

    pub(super) fn offers(&self, name: &str) -> bool {
        self.offered.iter().any(|offered| offered == name)
    }

    pub(super) fn schemas(&self) -> impl Iterator<Item = Value> + '_ {
        self.offered.iter().map(|name| {
            if name == SOURCE {
                json!({"type":"function","function":{
                    "name":SOURCE,
                    "description":"Return the pull request under review: its base commit, head commit and unified diff. The repository tools read files at the head commit.",
                    "parameters":{"type":"object","properties":{},"required":[],"additionalProperties":false}
                }})
            } else {
                json!({"type":"function","function":{
                    "name":VERDICT,
                    "description":"Record the review verdict on this card for the reviewed head commit. State the findings in your reply before you call this.",
                    "parameters":{"type":"object","properties":{
                        "verdict":{"type":"string","enum":["approve","request changes"]},
                        "reviewedHeadSha":{"type":"string","enum":[self.change.head]}},
                        "required":["verdict","reviewedHeadSha"],"additionalProperties":false}
                }})
            }
        })
    }

    pub(super) async fn run(&self, feed: &Feed, name: &str, args: &Value) -> Value {
        if name == SOURCE {
            return json!({"base":self.change.base,"head":self.change.head,
                "diff":self.change.diff,"truncated":self.change.truncated});
        }
        match self.record(args).await {
            Ok(recorded) => {
                feed.touch(&self.project);
                recorded
            }
            Err(reason) => json!({"isError":true,"content":reason}),
        }
    }

    async fn record(&self, args: &Value) -> Result<Value, String> {
        let input = Verdict::deserialize(args).map_err(|error| error.to_string())?;
        let verdict = match input.verdict {
            "approve" => ReviewVerdict::Approve,
            "request changes" => ReviewVerdict::RequestChanges,
            _ => return Err("verdict must be approve or request changes".to_owned()),
        };
        if input.reviewed_head_sha != self.change.head {
            return Err(format!(
                "reviewedHeadSha must be {}, the commit checked out for this review",
                self.change.head
            ));
        }
        let recorded = record_review_verdict(
            &self.pool,
            ReviewVerdictRequest {
                org_id: "local",
                factory_project_id: &self.project,
                work_item_id: &self.card,
                binding_id: &self.binding.id,
                thread_id: &self.binding.thread_id,
                resource_id: &self.binding.resource_id,
                session_id: &self.binding.session_id,
                tool_call_id: None,
                verdict,
                reviewed_head_sha: &self.change.head,
                findings: None,
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        serde_json::to_value(recorded).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_request_uses_the_commit_subject_as_title_and_keeps_the_details() {
        let (title, payload) = pull_request_payload(
            "card-1",
            "scarlett/card-a",
            "main",
            "Fix paging\n\nLast page was lost.",
        );
        assert_eq!(title, "Fix paging");
        assert_eq!(payload["title"], "Fix paging");
        assert_eq!(payload["head"], "scarlett/card-a");
        assert_eq!(payload["base"], "main");
        let body = payload["body"].as_str().unwrap_or_default();
        assert!(body.starts_with("Last page was lost.\n\n"));
        assert!(body.contains("card-1"));
    }

    #[test]
    fn only_github_remotes_have_a_pull_request_slug() {
        assert_eq!(github_slug("https://github.com/o/r.git"), Some("o/r"));
        assert_eq!(github_slug("https://gitlab.com/o/r.git"), None);
    }
}
