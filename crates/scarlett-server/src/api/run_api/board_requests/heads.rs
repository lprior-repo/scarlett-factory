use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::valid_sha;
use crate::units::{Feed, feed_events::bump_board_version};

pub(in crate::units) fn review_reset(mut metadata: Value) -> Value {
    for key in [
        "reviewVerdict", "reviewedHeadSha", "reviewedPullRequestNumber", "reviewedAt",
        "reviewFindings", "reviewCommentFailure", "reviewCommentTarget", "reviewCommentSource",
        "reviewCommentPosted", "reviewAcceptanceTests", "reviewRubric", "reviewedContractVersion",
    ] {
        metadata[key] = Value::Null;
    }
    metadata
}

pub(in crate::units) struct Push<'a> {
    pub provider: &'a str,
    pub repository: i64,
    pub number: i64,
    pub branch: &'a str,
    pub host: &'a str,
    pub installation: Option<&'a str>,
    pub before: &'a str,
    pub after: &'a str,
}

impl Push<'_> {
    pub(in crate::units) async fn apply(
        &self, pool: &PgPool, feed: &Feed, org: &str, project: &str,
    ) -> sqlx::Result<bool> {
        if self.before == self.after || !valid_sha(self.before) || !valid_sha(self.after) {
            return Ok(false);
        }
        let mut tx = pool.begin().await?;
        let card: Option<Uuid> = sqlx::query_scalar(
            "SELECT b.id FROM factory_board_run_change_requests a
             JOIN factory_run_bindings r ON r.id=a.binding_id
             JOIN factory_board_items b ON b.org_id=a.org_id AND b.factory_project_id=a.project_id
              AND b.id::text=r.work_item_id
             JOIN factory_project_source_control_connections c ON c.id::text=a.approved_target->>'connectionId'
              AND c.factory_project_id=a.project_id AND c.integration_id=a.provider
             JOIN source_control_installations i ON i.id::text=c.installation_id AND i.org_id=a.org_id
              AND i.id::text=a.approved_target->>'installationId' AND i.integration_id=a.provider
             JOIN factory_project_repositories pr ON pr.connection_id=c.id::text
              AND pr.repository_id=a.approved_target->>'repositoryId'
             JOIN source_control_repositories sr ON sr.id::text=pr.repository_id
              AND sr.installation_id=i.id::text AND sr.external_id=a.repository_id::text
             WHERE a.org_id=$1 AND a.project_id=$2 AND a.provider=$3 AND a.repository_id=$4
              AND a.number=$5 AND a.published_branch=$6 AND a.approved_target->>'host'=$7
              AND ($8::text IS NULL OR i.external_id=$8) AND a.merged_sha IS NULL
              AND a.delivery_error IS NULL AND b.metadata->>'openPullRequestNumber'=$5::bigint::text
             ORDER BY r.created_at DESC,r.id LIMIT 1 FOR UPDATE OF a,b FOR SHARE OF c,i,pr,sr",
        )
        .bind(org).bind(project).bind(self.provider).bind(self.repository).bind(self.number)
        .bind(self.branch).bind(self.host).bind(self.installation).fetch_optional(&mut *tx).await?;
        let Some(card) = card else { return Ok(false); };
        if !advance(&mut tx, org, project, card, self.number, self.before, self.after).await? {
            return Ok(false);
        }
        tx.commit().await?;
        feed.touch(project);
        Ok(true)
    }
}

pub(super) async fn advance(
    db: &mut PgConnection, org: &str, project: &str, card: Uuid, number: i64,
    before: &str, head: &str,
) -> sqlx::Result<bool> {
    if before == head || !valid_sha(head) { return Ok(false); }
    let reset = review_reset(json!({"pullRequestHeadSha":head,
        "pullRequestHeadAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "pullRequestHeadDeliveryId":null}));
    let changed = sqlx::query("UPDATE factory_board_items SET metadata=metadata || $5,
        revision=revision+1, updated_at=now(), changed_at=GREATEST(
        date_trunc('milliseconds', clock_timestamp()),changed_at + interval '1 millisecond')
        WHERE id=$1 AND org_id=$2 AND factory_project_id=$3
          AND metadata->>'openPullRequestNumber'=$4::bigint::text AND metadata->>'pullRequestHeadSha'=$6")
        .bind(card).bind(org).bind(project).bind(number).bind(reset).bind(before)
        .execute(&mut *db).await?.rows_affected() != 0;
    if changed { bump_board_version(db, org, project).await?; }
    Ok(changed)
}
