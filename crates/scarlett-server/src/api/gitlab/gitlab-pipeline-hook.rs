use super::{Feed, ParsedGitLabWebhook, bump_board_version, gitlab_webhook_host, linked_projects};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

struct Update<'a> {
    host: String,
    repository: i64,
    pipeline: i64,
    head: &'a str,
    branch: &'a str,
    status: &'a str,
    revision: Option<DateTime<Utc>>,
}

impl<'a> Update<'a> {
    fn parse(event: &'a ParsedGitLabWebhook) -> Option<Self> {
        if event.payload["object_kind"] != "pipeline" || event.delivery_id.len() > 256 {
            return None;
        }
        let host = gitlab_webhook_host(event)?;
        let repository = event.payload["project"]["id"].as_i64().filter(|id| *id > 0)?;
        let attributes = &event.payload["object_attributes"];
        let pipeline = attributes["id"].as_i64().filter(|id| *id > 0)?;
        let head = attributes["sha"].as_str().filter(|sha| {
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        })?;
        let branch = attributes["ref"].as_str().filter(|branch| !branch.is_empty() && branch.len() <= 1024)?;
        let status = attributes["status"].as_str()?;
        if !matches!(status, "created" | "waiting_for_resource" | "preparing" | "pending" | "running" | "success" | "failed" | "canceled" | "canceling" | "skipped" | "manual" | "scheduled") || host.is_empty() {
            return None;
        }
        let revision = attributes["updated_at"].as_str().and_then(|date| {
            DateTime::parse_from_rfc3339(date).or_else(|_| DateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S %z")).ok()
        }).map(|date| date.with_timezone(&Utc));
        Some(Self { host, repository, pipeline, head, branch, status, revision })
    }

    async fn persist(&self, pool: &PgPool, org: &str, project: &str, delivery: &str) -> sqlx::Result<bool> {
        let mut tx = pool.begin().await?;
        let claimed = sqlx::query("INSERT INTO scarlett_gitlab_pipeline_deliveries
            (org_id,project_id,host,repository_id,delivery_id) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
            .bind(org).bind(project).bind(&self.host).bind(self.repository).bind(delivery)
            .execute(&mut *tx).await?;
        if claimed.rows_affected() == 0 {
            return Ok(false);
        }
        let change = sqlx::query("INSERT INTO scarlett_gitlab_pipeline_states AS old
            (org_id,project_id,host,repository_id,pipeline_id,revision_at,status,head,ref)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
            ON CONFLICT (org_id,project_id,host,repository_id,pipeline_id) DO UPDATE
            SET revision_at=EXCLUDED.revision_at,status=EXCLUDED.status,head=EXCLUDED.head,ref=EXCLUDED.ref
            WHERE (old.revision_at IS NULL OR EXCLUDED.revision_at >= old.revision_at)
            AND old.head=EXCLUDED.head AND old.ref=EXCLUDED.ref
            AND (old.status IS DISTINCT FROM EXCLUDED.status OR old.revision_at IS DISTINCT FROM EXCLUDED.revision_at)")
            .bind(org).bind(project).bind(&self.host).bind(self.repository).bind(self.pipeline)
            .bind(self.revision).bind(self.status).bind(self.head).bind(self.branch)
            .execute(&mut *tx).await?.rows_affected() > 0;
        if change {
            bump_board_version(&mut *tx, org, project).await?;
        }
        tx.commit().await?;
        Ok(change)
    }
}

pub(super) async fn apply(pool: &PgPool, feed: &Feed, event: &ParsedGitLabWebhook) -> sqlx::Result<bool> {
    let Some(update) = Update::parse(event) else { return Ok(true) };
    let mut projects = linked_projects(pool, "gitlab", None, &update.repository.to_string(), Some(&update.host)).await?;
    projects.sort_unstable();
    projects.dedup();
    let mut ignored = true;
    for (org, project) in projects {
        if update.persist(pool, &org, &project, &event.delivery_id).await? {
            feed.touch(&project);
            ignored = false;
        }
    }
    Ok(ignored)
}
