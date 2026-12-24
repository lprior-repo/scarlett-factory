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
const MAX_FINDINGS_CHARS: usize = 6000;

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

pub(super) async fn close_replaced_pull_requests(
    pool: &PgPool,
    checkout: &Checkout,
    project: &str,
    card: &str,
    pull: &PullRequest,
) -> Result<(), String> {
    let number = i64::try_from(pull.number).map_err(|error| error.to_string())?;
    let replaced = retire_replaced_sources(pool, project, card, number)
        .await
        .map_err(|error| error.to_string())?;
    if replaced.is_empty() {
        return Ok(());
    }
    let slug = checkout
        .remote_url()
        .and_then(github_slug)
        .ok_or("the repository is not on GitHub")?;
    let token = checkout
        .remote_token()?
        .ok_or("the repository has no GitHub credential")?;
    let auth = GithubTokenAuth::new(token, None).map_err(|error| error.to_string())?;
    let access = auth.write_access();
    for old in replaced {
        if !access.close_pull(slug, old, pull.number).await {
            tracing::warn!(
                old,
                new = number,
                "replaced pull request could not be closed"
            );
        }
    }
    Ok(())
}

async fn retire_replaced_sources(
    pool: &PgPool,
    project: &str,
    card: &str,
    number: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE factory_work_item_sources
         SET state = 'closed', metadata = metadata || '{\"state\":\"closed\"}'::jsonb,
             revision = revision + 1, updated_at = now()
         WHERE org_id = 'local' AND factory_project_id = $1
           AND work_item_id = (SELECT work_item_id FROM factory_board_items
               WHERE org_id = 'local' AND factory_project_id = $1 AND id::text = $2)
           AND source_type = 'pull-request' AND state = 'open'
           AND metadata->'factoryAuthored' = 'true'::jsonb
           AND (metadata->>'githubPullRequestNumber')::bigint <> $3
         RETURNING (metadata->>'githubPullRequestNumber')::bigint",
    )
    .bind(project)
    .bind(card)
    .bind(number)
    .fetch_all(pool)
    .await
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
    findings: &'a str,
    #[serde(rename = "reviewedHeadSha")]
    reviewed_head_sha: &'a str,
}

pub(super) struct RecordedVerdict {
    pub(super) approved: bool,
    pub(super) findings: String,
    pub(super) card_revision: i32,
}

/// The target branch of the card's GitLab merge request, which its review
/// diffs against. Cards without one return `None` and keep the parent range.
pub(super) async fn merge_request_base_branch(
    pool: &PgPool,
    project: &str,
    card: &str,
) -> Result<Option<String>, String> {
    let sources: Vec<(bool, Option<String>)> = sqlx::query_as(
        "SELECT COALESCE(s.state = 'open', false), s.metadata->>'baseBranch'
         FROM factory_board_items b
         JOIN factory_work_item_sources s ON s.org_id = b.org_id
           AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id
         WHERE b.org_id = 'local' AND b.factory_project_id = $1 AND b.id::text = $2
           AND s.integration_id = 'gitlab' AND s.source_type = 'pull-request'",
    )
    .bind(project)
    .bind(card)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut open = sources.iter().filter(|(open, _)| *open);
    let base = match (sources.as_slice(), open.next(), open.next()) {
        ([], ..) => return Ok(None),
        ([(_, base)], ..) | (_, Some((_, base)), None) => base,
        _ => {
            return Err(format!(
                "card {card} has several merge requests; none is the one to review"
            ));
        }
    };
    base.as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
        .map(|branch| Some(branch.to_owned()))
        .ok_or_else(|| format!("the merge request of card {card} has no target branch"))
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
        // A merge request review diffs against its merge base with the target
        // branch; other cards keep the parent-commit range.
        let base_branch = merge_request_base_branch(pool, &project, &card).await?;
        Ok(Some(Self {
            pool: pool.clone(),
            binding: binding.clone(),
            project,
            card,
            offered,
            change: checkout.review_change(base_branch.as_deref()).await?,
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
                    "description":"Record the review verdict on this card for the reviewed head commit. Factory then decides where the card goes: requested changes send it back to be rebuilt with your findings, an approved pull request waits for a person to merge it.",
                    "parameters":{"type":"object","properties":{
                        "verdict":{"type":"string","enum":["approve","request changes"]},
                        "findings":{"type":"string","minLength":1,"description":"What must change, each with file, line and how to fix it. The next build reads only this. For an approval, what you checked."},
                        "reviewedHeadSha":{"type":"string","description":"The head commit SHA returned by factory_get_review_source."}},
                        "required":["verdict","findings","reviewedHeadSha"],"additionalProperties":false}
                }})
            }
        })
    }

    pub(super) async fn run(
        &self,
        feed: &Feed,
        name: &str,
        args: &Value,
    ) -> (Value, Option<RecordedVerdict>) {
        if name == SOURCE {
            return (
                json!({"base":self.change.base,"head":self.change.head,
                "diff":self.change.diff,"truncated":self.change.truncated}),
                None,
            );
        }
        match self.record(args).await {
            Ok((result, recorded)) => {
                feed.touch(&self.project);
                (result, Some(recorded))
            }
            Err(reason) => (json!({"isError":true,"content":reason}), None),
        }
    }

    async fn record(&self, args: &Value) -> Result<(Value, RecordedVerdict), String> {
        let input = Verdict::deserialize(args).map_err(|error| error.to_string())?;
        let findings = input.findings.trim();
        if findings.is_empty() {
            return Err("findings must not be empty".to_owned());
        }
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
                findings: Some(findings),
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let settled = RecordedVerdict {
            approved: verdict == ReviewVerdict::Approve,
            findings: findings.chars().take(MAX_FINDINGS_CHARS).collect(),
            card_revision: recorded.card_revision,
        };
        serde_json::to_value(recorded)
            .map(|result| (result, settled))
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review_tools(head: &str) -> ReviewTools {
        ReviewTools {
            pool: PgPool::connect_lazy("postgres://localhost/review_schema_test")
                .expect("lazy PostgreSQL pool is valid"),
            binding: RunBinding {
                id: "binding".into(),
                thread_id: "thread".into(),
                session_id: "session".into(),
                resource_id: "project".into(),
            },
            project: "project".into(),
            card: "card".into(),
            offered: vec![VERDICT.to_owned()],
            change: ReviewChange {
                base: "base".into(),
                head: head.into(),
                diff: String::new(),
                truncated: false,
            },
        }
    }

    #[tokio::test]
    async fn review_verdict_schema_is_stable_across_head_commits() {
        let first = review_tools("1111111111111111111111111111111111111111");
        let second = review_tools("2222222222222222222222222222222222222222");
        let first_schema = first.schemas().collect::<Vec<_>>();
        let second_schema = second.schemas().collect::<Vec<_>>();
        assert_eq!(first_schema, second_schema);
    }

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

    #[tokio::test]
    async fn a_new_pull_request_retires_only_the_cards_own_open_ones()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            &db.url(),
        );
        let pool = &storage.pool;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let card = "f3400000-0000-4000-8000-000000000013";
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                 stages, stage_history, sessions, metadata, revision, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'local', 'project', 'card', 'work', '[]', '[]', '{}', '{}', 1,
                 'local', now(), now(), now())",
        )
        .bind(card)
        .execute(pool)
        .await?;
        for (work, number, state, authored) in [
            ("card", 1, "closed", true),
            ("card", 2, "open", true),
            ("card", 3, "open", false),
            ("card", 4, "open", true),
            ("other", 5, "open", true),
        ] {
            sqlx::query(
                "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id,
                    work_item_id, provider, integration_id, source_type, external_id, state,
                    labels, metadata, role, revision, created_at, updated_at)
                 VALUES (gen_random_uuid(), 'local', 'project', $1, 'github', 'github',
                    'pull-request', $2, $3, '[]', $4, 'attached', 1, now(), now())",
            )
            .bind(work)
            .bind(format!("pull-request:{number}"))
            .bind(state)
            .bind(json!({"githubPullRequestNumber":number,"factoryAuthored":authored}))
            .execute(pool)
            .await?;
        }
        assert_eq!(
            retire_replaced_sources(pool, "project", card, 4).await?,
            [2]
        );
        assert!(
            retire_replaced_sources(pool, "project", card, 4)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn only_github_remotes_have_a_pull_request_slug() {
        assert_eq!(github_slug("https://github.com/o/r.git"), Some("o/r"));
        assert_eq!(github_slug("https://gitlab.com/o/r.git"), None);
    }

    /// Stores a card with these merge request sources as (state, target branch).
    async fn card(
        pool: &PgPool,
        project: &str,
        sources: &[(&str, Option<&str>)],
    ) -> Result<String, sqlx::Error> {
        let work: String = sqlx::query_scalar(
            "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at)
             VALUES (gen_random_uuid(),'local',$1,'Card',1,now(),now()) RETURNING id::text",
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        for (state, base) in sources {
            sqlx::query("INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,state,labels,metadata,role,revision,created_at,updated_at)
                 SELECT key,'local',$1,$2,'gitlab','gitlab','pull-request',key::text,key::text,$4,'[]',$3::jsonb,'linked',1,now(),now() FROM (SELECT gen_random_uuid() AS key) k")
                .bind(project)
                .bind(&work)
                .bind(json!({"baseBranch": base}).to_string())
                .bind(state)
                .execute(pool)
                .await?;
        }
        sqlx::query_scalar("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
             VALUES (gen_random_uuid(),'local',$1,$2,'review','[\"pr-review\"]','[]','{}','{}',1,'local',now(),now(),now()) RETURNING id::text")
            .bind(project)
            .bind(&work)
            .fetch_one(pool)
            .await
    }

    #[tokio::test]
    async fn turn_review_diffs_a_merge_request_against_its_target_branch()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let project = "f6000000-0000-4000-8000-000000000001";
        for (sources, expected) in [
            (vec![], Ok(None)),
            (vec![("open", Some("release/2"))], Ok(Some("release/2"))),
            (
                vec![("closed", Some("old")), ("open", Some("main"))],
                Ok(Some("main")),
            ),
            (vec![("open", None)], Err("no target branch")),
            (vec![("open", Some(" "))], Err("no target branch")),
            (
                vec![("open", Some("a")), ("open", Some("b"))],
                Err("several merge requests"),
            ),
        ] {
            let card = card(&pool, project, &sources).await?;
            let found = merge_request_base_branch(&pool, project, &card).await;
            match expected {
                Ok(base) => assert_eq!(found?.as_deref(), base, "{sources:?}"),
                Err(cause) => assert!(found.unwrap_err().contains(cause), "{sources:?}"),
            }
        }
        Ok(())
    }
}
