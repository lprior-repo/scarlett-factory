use scarlett_core::board_engine::{
    board_events::PullRequestSource, factory_contract::work_item_branch,
    pull_requests::pull_request_source_number,
};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};

use super::factory_intake_registry::{RegistryError, keeps_review_placements, registry_snapshot};
use super::factory_session_repository::StoredRunCard;

pub(super) async fn review_branch(
    pool: &PgPool,
    item: &str,
    project: &str,
) -> Result<Option<String>, sqlx::Error> {
    let source = sqlx::query_scalar::<_, Json<PullRequestSource>>(
        "SELECT jsonb_build_object('provider', s.integration_id, 'metadata', s.metadata)
         FROM factory_board_items b JOIN factory_work_item_sources s
            ON s.work_item_id = b.work_item_id AND s.org_id = b.org_id
            AND s.factory_project_id = b.factory_project_id
         WHERE b.id = $1::uuid AND b.org_id = 'local' AND b.factory_project_id = $2
            AND s.role = 'attached' AND s.source_type = 'pull-request'
         ORDER BY s.created_at, s.id LIMIT 1",
    )
    .bind(item)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    Ok(source.and_then(|source| attached_branch(item, &source)))
}

fn attached_branch(item: &str, source: &PullRequestSource) -> Option<String> {
    let number = pull_request_source_number(source)?;
    let gitlab = source.provider.as_ref().and_then(|value| value.as_str()) == Some("gitlab");
    Some(work_item_branch(&json!({
        "id": item,
        "source": if gitlab { "gitlab-pr" } else { "github-pr" },
        "workItem": {"metadata": {"number": number}}
    })))
}

pub(super) async fn is_pull_request_review(
    pool: &PgPool,
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    card: &StoredRunCard,
) -> Result<bool, RegistryError> {
    let snapshot = registry_snapshot(pool, org, project).await?;
    let board = card.board.as_deref();
    let keeps_review = if board == Some("review") {
        if card.project != project {
            keeps_review_placements(connection, org, &card.project).await?
        } else {
            snapshot.keeps_review_placements()
        }
    } else {
        false
    };
    let remapped = (board == Some("review") && !keeps_review)
        || (board.is_none() && card.primary_pull_request);
    let board = if remapped {
        "work"
    } else {
        board.unwrap_or("work")
    };
    let stage = card.stage.as_deref().map(|stage| {
        if remapped && stage == "review" {
            "pr-review"
        } else {
            stage
        }
    });
    Ok(stage.is_some_and(|stage| {
        snapshot.compile().into_iter().any(|entry| {
            entry.arrival.id == board && entry.arrival.pull_request_review.as_deref() == Some(stage)
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_review_uses_the_provider_number_and_card_suffix() {
        let item = "00000000-0000-4000-8000-0123456789ab";
        for (provider, metadata, expected) in [
            (
                "github",
                json!({"githubPullRequestNumber": 32}),
                Some("factory/pr-32-0123456789ab"),
            ),
            (
                "gitlab",
                json!({"gitlabMergeRequestIid": 21}),
                Some("factory/gitlab-mr-21-0123456789ab"),
            ),
            ("github", json!({"number": 0}), None),
        ] {
            let source =
                serde_json::from_value(json!({"provider": provider, "metadata":metadata})).unwrap();
            assert_eq!(attached_branch(item, &source).as_deref(), expected);
        }
    }
}
