use std::time::Duration;

use scarlett_core::contracts::gitlab_reference::decode_merge_request_reference;
use scarlett_runtime::run_start::checkout::mapped_remote;
use sqlx::PgPool;

use super::ProjectReads;
use super::factory_feed_events::bump_board_version;
use super::github_collaborator::GithubTokenAuth;

const MARKER: &str = "<!-- scarlett-review -->";
const SETTING: &str = "SCARLETT_REVIEW_COMMENTS";
const MAX_FINDINGS: usize = 20_000;
const BATCH: i64 = 20;

/// Cards whose recorded verdict is for the current head and is not posted yet,
/// with the pull request source that verdict belongs to.
const UNPOSTED: &str = "SELECT s.id::text AS source, b.id::text AS id, b.factory_project_id AS project, s.integration_id AS integration,
   s.external_id, s.url, b.metadata->>'reviewVerdict' AS verdict,
   b.metadata->>'reviewedHeadSha' AS head, b.metadata->>'reviewedAt' AS reviewed_at,
   b.metadata->>'reviewFindings' AS findings
 FROM factory_board_items b
 JOIN factory_work_item_sources s ON s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id
   AND s.work_item_id=b.work_item_id AND s.source_type='pull-request'
   AND s.integration_id IN ('github','gitlab')
   AND (s.integration_id <> 'gitlab' OR COALESCE(s.state,'open') = 'open')
 WHERE b.org_id='local' AND b.metadata->>'reviewVerdict' IS NOT NULL
   AND b.metadata->>'reviewedAt' IS NOT NULL AND b.metadata->>'reviewedHeadSha' IS NOT NULL
   AND lower(b.metadata->>'reviewedHeadSha')
     = lower(COALESCE(b.metadata->>'pullRequestHeadSha', b.metadata->>'reviewedHeadSha'))
   AND b.metadata->>'reviewCommentPosted' IS DISTINCT FROM b.metadata->>'reviewedAt'
   AND s.id::text COLLATE \"C\" > $1
 ORDER BY s.id::text COLLATE \"C\" LIMIT $2";

const MARK_POSTED: &str = "UPDATE factory_board_items
 SET metadata=metadata || jsonb_build_object('reviewCommentPosted', $3::text),
   changed_at=GREATEST(date_trunc('milliseconds',clock_timestamp()),
     date_trunc('milliseconds',changed_at) + interval '1 millisecond')
 WHERE org_id='local' AND factory_project_id=$1 AND id::text=$2 AND metadata->>'reviewedAt'=$3
   AND metadata->>'reviewedHeadSha'=$4
   AND lower(COALESCE(metadata->>'pullRequestHeadSha',$4))=lower($4)";

#[derive(sqlx::FromRow)]
struct Unposted {
    source: String,
    id: String,
    project: String,
    integration: String,
    external_id: String,
    url: Option<String>,
    verdict: String,
    head: String,
    reviewed_at: String,
    findings: Option<String>,
}

/// The pull request a comment goes to, and its name in the setting.
#[derive(Debug, PartialEq)]
enum Target {
    GitLab {
        host: String,
        project: String,
        iid: u64,
    },
    GitHub {
        slug: String,
        number: u64,
    },
}

impl Target {
    fn of(card: &Unposted) -> Option<Self> {
        if card.integration == "gitlab" {
            let reference = card.external_id.strip_prefix("pull-request:")?;
            let reference = decode_merge_request_reference(reference)?;
            return Some(Self::GitLab {
                host: reference.host,
                project: reference.project_id.to_string(),
                iid: reference.merge_request_iid,
            });
        }
        let (slug, number) = card
            .url
            .as_deref()?
            .strip_prefix("https://github.com/")?
            .split_once("/pull/")?;
        Some(Self::GitHub {
            slug: slug.to_owned(),
            number: number.parse().ok()?,
        })
    }

    fn repository(&self) -> String {
        match self {
            Self::GitLab { host, project, .. } => format!("gitlab:{host}/{project}"),
            Self::GitHub { slug, .. } => format!("github:{slug}"),
        }
    }
}

/// Repositories the owner allowed comments on, as
/// `gitlab:<host>/<project id>,github:<owner>/<repo>`.
fn allowed(setting: Option<&str>) -> Vec<String> {
    setting
        .unwrap_or_default()
        .split(',')
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect()
}

/// Findings are model output: they must not run GitLab quick actions, notify
/// people or carry our marker.
fn inert(findings: &str) -> String {
    let mut text = String::with_capacity(findings.len() + 64);
    for line in findings.lines() {
        if line.trim_start().starts_with('/') {
            text.push('\\');
        }
        text.push_str(&line.replace("<!--", "&lt;!--").replace('@', "@\u{200b}"));
        text.push('\n');
    }
    if let Some((end, _)) = text.char_indices().nth(MAX_FINDINGS) {
        text.truncate(end);
        text.push('…');
    }
    text
}

fn comment(card: &Unposted) -> String {
    let verdict = if card.verdict == "approve" {
        "approved"
    } else {
        "changes requested"
    };
    format!(
        "{MARKER}\n**Scarlett review: {verdict}** for commit `{}`\n\n{}",
        card.head,
        inert(card.findings.as_deref().unwrap_or_default())
    )
}

/// Posts the verdict. `false` means the pull request moved on to another
/// commit, whose own review will be posted instead.
async fn post(storage: &ProjectReads, card: &Unposted, target: &Target) -> Result<bool, String> {
    let current = |live: &str| live.eq_ignore_ascii_case(&card.head);
    match target {
        Target::GitLab { host, project, iid } => {
            let client = storage
                .gitlab
                .as_ref()
                .filter(|client| client.serves(host))
                .ok_or_else(|| format!("no GitLab connection for {host}"))?;
            if !client
                .native_review_head(project, *iid, storage.review_group.as_deref())
                .await?
                .as_deref()
                .is_some_and(current)
            {
                return Ok(false);
            }
            return client
                .upsert_note(project, *iid, MARKER, &comment(card), &card.head)
                .await;
        }
        Target::GitHub { slug, number } => {
            let mapped;
            let access = match storage.github_write_access(None).await {
                Some(access) => access,
                None => {
                    let token = mapped_remote("local", &card.project, None)?
                        .and_then(|(_, token)| token)
                        .ok_or("no GitHub credential for this project")?;
                    mapped =
                        GithubTokenAuth::new(token, None).map_err(|error| error.to_string())?;
                    mapped.write_access()
                }
            };
            match access.pull_head(slug, *number).await? {
                Some(live) if current(&live) => {
                    access
                        .upsert_comment(slug, *number, MARKER, &comment(card))
                        .await?;
                }
                Some(_) => return Ok(false),
                None => {}
            }
        }
    }
    // A closed GitHub pull request needs no comment, so it counts as settled too.
    Ok(true)
}

/// Remembers which verdict was posted, unless a newer one was recorded meanwhile.
async fn mark(pool: &PgPool, card: &Unposted) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let marked = sqlx::query(MARK_POSTED)
        .bind(&card.project)
        .bind(&card.id)
        .bind(&card.reviewed_at)
        .bind(&card.head)
        .execute(&mut *transaction)
        .await?
        .rows_affected()
        == 1;
    if marked {
        bump_board_version(&mut *transaction, "local", &card.project).await?;
    }
    transaction.commit().await?;
    Ok(marked)
}

/// Handles the next batch; the cursor moves past failures so one unreachable
/// repository cannot starve the others.
pub(super) async fn pass(storage: &ProjectReads, allowed: &[String], cursor: &mut String) -> u64 {
    let cards: Vec<Unposted> = match sqlx::query_as(UNPOSTED)
        .bind(&*cursor)
        .bind(BATCH)
        .fetch_all(&storage.pool)
        .await
    {
        Ok(cards) => cards,
        Err(error) => {
            tracing::warn!(%error, "review comment lookup failed");
            return 0;
        }
    };
    *cursor = match cards.last() {
        Some(last) if cards.len() as i64 == BATCH => last.source.clone(),
        _ => String::new(),
    };
    let mut posted = 0;
    for card in &cards {
        let Some(target) = Target::of(card) else {
            continue;
        };
        if !allowed.contains(&target.repository().to_ascii_lowercase()) {
            continue;
        }
        let settled = match post(storage, card, &target).await {
            Ok(true) => mark(&storage.pool, card)
                .await
                .map_err(|error| error.to_string()),
            Ok(false) => Ok(false),
            Err(error) => Err(error),
        };
        match settled {
            Ok(settled) => posted += u64::from(settled),
            Err(error) => {
                tracing::warn!(%error, card = %card.id, repository = %target.repository(), "review comment failed");
            }
        }
    }
    posted
}

/// Posts recorded review verdicts on the pull requests of the repositories
/// named in `SCARLETT_REVIEW_COMMENTS`; without it nothing is ever posted.
pub(crate) async fn run(
    storage: ProjectReads,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> u64 {
    let allowed = allowed(crate::launch_environment::var(SETTING).as_deref());
    if allowed.is_empty() {
        let _ = stop.wait_for(|stopped| *stopped).await;
        return 0;
    }
    let mut cursor = String::new();
    let mut count = 0u64;
    let mut interval = tokio::time::interval(Duration::from_secs(30));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return count,
            posted = async { interval.tick().await; pass(&storage, &allowed, &mut cursor).await } => {
                count = count.saturating_add(posted);
            }
        }
    }
}

#[cfg(test)]
#[path = "factory-review-comments-tests.rs"]
mod tests;
