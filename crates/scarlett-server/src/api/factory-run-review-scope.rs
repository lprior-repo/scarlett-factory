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

pub(super) async fn is_own_publication(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    item: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_items b JOIN scarlett.event e
            ON e.org_id = b.org_id AND e.factory_project_id = b.factory_project_id
            AND e.work_item_id = b.id::text
         WHERE b.id = $1::uuid AND b.org_id = $2 AND b.factory_project_id = $3
            AND e.kind = 'publish' AND e.detail->>'kind' = 'candidate_branch'
            AND e.detail->>'commit' = b.metadata->>'pullRequestHeadSha')",
    )
    .bind(item)
    .bind(org)
    .bind(project)
    .fetch_one(connection)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;

    const PROJECT: &str = "f3400000-0000-4000-8000-000000000001";
    const OTHER_PROJECT: &str = "f3400000-0000-4000-8000-000000000002";
    const CARD: &str = "f3400000-0000-4000-8000-000000000003";
    const OTHER_CARD: &str = "f3400000-0000-4000-8000-000000000004";
    const HEAD: &str = "57706b823971bbff4d1f0362dad9c8a3332e39c0";
    const PUSHED: &str = "11106b823971bbff4d1f0362dad9c8a3332e39c0";

    #[tokio::test]
    async fn only_the_exact_commit_this_card_published_is_trusted()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        let pool = &storage.pool;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        scarlett_runtime::events::ensure_schema(pool).await?;
        for (project, card, work) in [
            (PROJECT, CARD, "f3400000-0000-4000-8000-000000000005"),
            (PROJECT, OTHER_CARD, "f3400000-0000-4000-8000-000000000006"),
        ] {
            sqlx::query(
                "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
                 VALUES ($1::uuid, 'local', 'local', 'Fixture', now(), now()) ON CONFLICT DO NOTHING",
            )
            .bind(project)
            .execute(pool)
            .await?;
            sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
                 VALUES ($1::uuid, 'local', $2, 'Fixture', now(), now())")
                .bind(work).bind(project).execute(pool).await?;
            sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                 stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
                 VALUES ($1::uuid, 'local', $2, $3, 'work', '[\"pr-review\"]', '[]', '{}', $4,
                         1, 'local', now(), now(), now())")
                .bind(card).bind(project).bind(work)
                .bind(json!({"pullRequestHeadSha": HEAD}))
                .execute(pool).await?;
        }
        for (case, project, card, kind, commit, trusted) in [
            (
                "other card",
                PROJECT,
                OTHER_CARD,
                "candidate_branch",
                HEAD,
                false,
            ),
            (
                "other project",
                OTHER_PROJECT,
                CARD,
                "candidate_branch",
                HEAD,
                false,
            ),
            ("other kind", PROJECT, CARD, "protected", HEAD, false),
            (
                "later push",
                PROJECT,
                CARD,
                "candidate_branch",
                PUSHED,
                false,
            ),
            ("own commit", PROJECT, CARD, "candidate_branch", HEAD, true),
        ] {
            sqlx::query(
                "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id,
                    work_item_id, run_id, role, detail)
                 VALUES ($1, 'publish', now(), 'local', $2, $3, 'run', 'work', $4)",
            )
            .bind(case)
            .bind(project)
            .bind(card)
            .bind(json!({"kind": kind, "commit": commit}))
            .execute(pool)
            .await?;
            let mut connection = pool.acquire().await?;
            assert_eq!(
                is_own_publication(&mut connection, "local", PROJECT, CARD).await?,
                trusted,
                "{case}"
            );
        }
        sqlx::query("UPDATE factory_board_items SET metadata = '{}' WHERE id = $1::uuid")
            .bind(CARD)
            .execute(pool)
            .await?;
        assert!(
            !is_own_publication(&mut *pool.acquire().await?, "local", PROJECT, CARD).await?,
            "a card without a recorded head"
        );
        Ok(())
    }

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
