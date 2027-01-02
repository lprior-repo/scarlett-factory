use std::time::Duration;

use scarlett_core::contracts::gitlab_reference::decode_merge_request_reference;
use scarlett_runtime::pg::source_control_target::SourceControlTarget;
use serde::Deserialize;

use super::ProjectReads;
use super::feed_events::bump_board_version;
const MARKER: &str = "<!-- scarlett-review -->";
const SETTING: &str = "SCARLETT_REVIEW_COMMENTS";
const MAX_FINDINGS: usize = 20_000;
const BATCH: i64 = 20;

/// Cards whose recorded verdict is for the current head and is not posted yet,
/// with the pull request source that verdict belongs to.
const UNPOSTED: &str = "SELECT b.id::text AS id, b.org_id AS org, b.factory_project_id AS project,
   COALESCE(s.integration_id,'') AS integration, COALESCE(s.external_id,'') AS external_id,
   s.url, b.metadata->>'reviewVerdict' AS verdict, b.metadata->>'reviewedHeadSha' AS head,
   b.metadata->>'reviewedAt' AS reviewed_at, b.metadata->>'reviewFindings' AS findings,
   NULLIF(b.metadata->'reviewCommentTarget','null'::jsonb) AS pin,
   b.metadata->'reviewedPullRequestNumber' AS number
 FROM factory_board_items b
 LEFT JOIN LATERAL (
   SELECT s.integration_id,s.external_id,s.url,s.state FROM factory_work_item_sources s
   WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id
     AND s.work_item_id=b.work_item_id AND s.source_type='pull-request'
     AND s.integration_id IN ('github','gitlab')
     AND (b.metadata->>'reviewCommentSource' IS NULL OR s.id::text=b.metadata->>'reviewCommentSource')
   ORDER BY s.id LIMIT 1
 ) s ON true
 WHERE b.metadata->>'reviewVerdict' IS NOT NULL
   AND b.metadata->>'reviewedAt' IS NOT NULL AND b.metadata->>'reviewedHeadSha' IS NOT NULL
   AND (s.integration_id IS NOT NULL OR b.metadata->>'reviewCommentSource' IS NOT NULL)
   AND (s.integration_id IS DISTINCT FROM 'gitlab' OR COALESCE(s.state,'open') = 'open')
   AND lower(b.metadata->>'reviewedHeadSha')
     = lower(COALESCE(b.metadata->>'pullRequestHeadSha', b.metadata->>'reviewedHeadSha'))
   AND b.metadata->>'reviewCommentPosted' IS DISTINCT FROM b.metadata->>'reviewedAt'
   AND b.metadata->>'reviewCommentFailure' IS NULL
   AND b.id::text COLLATE \"C\" > $1
 ORDER BY b.id::text COLLATE \"C\" LIMIT $2";

const CURRENT_VERDICT: &str = "SELECT id FROM factory_board_items
 WHERE org_id=$5 AND factory_project_id=$1 AND id::text=$2 AND metadata->>'reviewedAt'=$3
   AND metadata->>'reviewedHeadSha'=$4
   AND lower(COALESCE(metadata->>'pullRequestHeadSha',$4))=lower($4)
   AND metadata->>'reviewCommentPosted' IS DISTINCT FROM $3
   AND metadata->>'reviewCommentFailure' IS NULL FOR UPDATE";

const SETTLE: &str = "UPDATE factory_board_items
 SET metadata=metadata || CASE WHEN $2::text IS NULL
    THEN jsonb_build_object('reviewCommentPosted', metadata->>'reviewedAt')
    ELSE jsonb_build_object('reviewCommentFailure', $2::text) END,
   changed_at=GREATEST(date_trunc('milliseconds',clock_timestamp()),
     date_trunc('milliseconds',changed_at) + interval '1 millisecond')
 WHERE id=$1";

#[derive(sqlx::FromRow)]
struct Unposted {
    id: String,
    org: String,
    project: String,
    integration: String,
    external_id: String,
    url: Option<String>,
    verdict: String,
    head: String,
    reviewed_at: String,
    findings: Option<String>,
    pin: Option<serde_json::Value>,
    number: Option<serde_json::Value>,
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
    fn of(card: &Unposted, github: &crate::github_endpoint::GithubEndpoint) -> Option<Self> {
        if card.integration == "gitlab" {
            let reference = card.external_id.strip_prefix("pull-request:")?;
            let reference = decode_merge_request_reference(reference)?;
            return Some(Self::GitLab {
                host: reference.host,
                project: reference.project_id.to_string(),
                iid: reference.merge_request_iid,
            });
        }
        let (slug, number) = github.pull_target(card.url.as_deref()?)?;
        Some(Self::GitHub {
            slug: slug.to_owned(),
            number,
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

enum Delivery {
    Posted,
    Retry,
    Refused(&'static str),
}

const UNAPPROVED: &str = "Review comment not posted: no source-control connection was pinned when the verdict was recorded.";
const CHANGED: &str = "Review comment not posted: the approved source-control connection or target changed or was removed.";

impl Target {
    fn matches(&self, pin: &SourceControlTarget, number: Option<u64>) -> bool {
        match self {
            Self::GitLab { host, project, iid } => pin.host == *host && pin.repository == *project && number == Some(*iid),
            Self::GitHub { slug, number: id } => pin.host == "github.com" && pin.repository.eq_ignore_ascii_case(slug) && number == Some(*id),
        }
    }
}

async fn post(
    storage: &ProjectReads, card: &Unposted, target: &Target, pin: &SourceControlTarget,
    external_installation: &str,
) -> Result<Delivery, String> {
    let current = |live: &str| live.eq_ignore_ascii_case(&card.head);
    match target {
        Target::GitLab { project, iid, .. } => {
            let client = storage.gitlab_for(&card.org, &card.project, &pin.connection_id.to_string())
                .await.map_err(|cause| cause.to_string())?;
            let Some(client) = client else { return Ok(Delivery::Refused(CHANGED)); };
            if !client.native_review_head(project, *iid, storage.review_group.as_deref())
                .await?.as_deref().is_some_and(current) {
                return Ok(Delivery::Retry);
            }
            if !client.upsert_note(project, *iid, MARKER, &comment(card), &card.head).await? {
                return Ok(Delivery::Retry);
            }
        }
        Target::GitHub { slug, number } => {
            let installation = external_installation.parse::<u64>().ok()
                .filter(|n| (1..=9_007_199_254_740_991).contains(n));
            let access = storage.github_write_access(&card.org, installation, true).await?;
            let Some(access) = access else { return Ok(Delivery::Refused(CHANGED)); };
            match access.pull_head(slug, *number).await? {
                Some(live) if current(&live) => access.upsert_comment(slug, *number, MARKER, &comment(card)).await?,
                Some(_) => return Ok(Delivery::Retry),
                None => {}
            }
        }
    }
    Ok(Delivery::Posted)
}

async fn settle(storage: &ProjectReads, card: &Unposted, target: Option<&Target>) -> Result<bool, String> {
    let mut transaction = storage.pool.begin().await.map_err(|error| error.to_string())?;
    let id = sqlx::query_scalar::<_, uuid::Uuid>(CURRENT_VERDICT)
        .bind(&card.project).bind(&card.id).bind(&card.reviewed_at).bind(&card.head).bind(&card.org)
        .fetch_optional(&mut *transaction).await.map_err(|error| error.to_string())?;
    let Some(id) = id else { return Ok(false); };
    let delivery = delivery(storage, card, target, &mut transaction).await?;
    let failure = match delivery {
        Delivery::Posted => None,
        Delivery::Retry => return Ok(false),
        Delivery::Refused(reason) => Some(reason),
    };
    sqlx::query(SETTLE).bind(id).bind(failure).execute(&mut *transaction)
        .await.map_err(|error| error.to_string())?;
    bump_board_version(&mut *transaction, "local", &card.project).await.map_err(|error| error.to_string())?;
    transaction.commit().await.map_err(|error| error.to_string())?;
    Ok(failure.is_none())
}

async fn delivery(
    storage: &ProjectReads, card: &Unposted, target: Option<&Target>, tx: &mut sqlx::PgConnection,
) -> Result<Delivery, String> {
    let pin = card.pin.as_ref().and_then(|value| SourceControlTarget::deserialize(value).ok());
    let Some(pin) = pin else { return Ok(Delivery::Refused(UNAPPROVED)); };
    let Some(target) = target.filter(|target| target.matches(&pin, card.number.as_ref().and_then(serde_json::Value::as_u64))) else {
        return Ok(Delivery::Refused(CHANGED));
    };
    let installation = pin.lock(tx, (&card.org, &card.project), &card.integration)
        .await.map_err(|error| error.to_string())?;
    let Some(installation) = installation else { return Ok(Delivery::Refused(CHANGED)); };
    post(storage, card, target, &pin, &installation).await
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
        Some(last) if cards.len() as i64 == BATCH => last.id.clone(),
        _ => String::new(),
    };
    let mut posted = 0;
    for card in &cards {
        let target = Target::of(card, &storage.github_endpoint);
        if let Some(target) = &target {
            if !allowed.contains(&target.repository().to_ascii_lowercase()) && card.pin.is_none() {
                continue;
            }
            if card.pin.is_some() && !allowed.contains(&target.repository().to_ascii_lowercase()) {
                let approved = card.pin.as_ref().and_then(|value| SourceControlTarget::deserialize(value).ok());
                if !approved.is_some_and(|pin| {
                    let repository = if pin.host == "github.com" { format!("github:{}",pin.repository) }
                        else { format!("gitlab:{}/{}",pin.host,pin.repository) };
                    allowed.contains(&repository.to_ascii_lowercase())
                }) { continue; }
            }
        }
        let settled = settle(storage, card, target.as_ref()).await;
        match settled {
            Ok(settled) => posted += u64::from(settled),
            Err(error) => {
                tracing::warn!(%error, card = %card.id, "review comment failed");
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
#[path = "review-comments-tests.rs"]
mod tests;
