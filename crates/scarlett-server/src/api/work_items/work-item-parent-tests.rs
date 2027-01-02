use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::PgPool;

use super::{Relation, validate};

const ORG: &str = "local";
const PROJECT: &str = "75000000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "75000000-0000-4000-8000-000000000002";
const CHILD: &str = "75000000-0000-4000-8000-000000000003";
const PARENT: &str = "75000000-0000-4000-8000-000000000004";
const ANCESTOR: &str = "75000000-0000-4000-8000-000000000005";
const WORK: &str = "75000000-0000-4000-8000-000000000006";
const FOREIGN_ORG: &str = "75000000-0000-4000-8000-000000000007";
const FOREIGN_PROJECT: &str = "75000000-0000-4000-8000-000000000008";

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    for (id, org, project, work, parent) in [
        (CHILD, ORG, PROJECT, WORK, None),
        (PARENT, ORG, PROJECT, PARENT, Some(ANCESTOR)),
        (ANCESTOR, ORG, PROJECT, ANCESTOR, None),
        (FOREIGN_ORG, "foreign", PROJECT, FOREIGN_ORG, Some(CHILD)),
        (
            FOREIGN_PROJECT,
            ORG,
            OTHER_PROJECT,
            FOREIGN_PROJECT,
            Some(CHILD),
        ),
    ] {
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id,
                 parent_board_item_id, stages, stage_history, sessions, created_by, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, $4, $5, '[]', '[]', '{}', 'local', now(), now())",
        )
        .bind(id)
        .bind(org)
        .bind(project)
        .bind(work)
        .bind(parent)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn normalized_parent_graph_uses_scoped_card_ids_and_detects_cycles() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let mut conn = pool.acquire().await?;
    crate::fresh_schema::ensure_public_schema(&mut conn).await?;
    seed(&pool).await?;

    assert_eq!(
        validate(&mut conn, ORG, PROJECT, CHILD, PARENT).await?,
        Relation::Valid
    );
    for parent in [WORK, FOREIGN_ORG, FOREIGN_PROJECT] {
        assert_eq!(
            validate(&mut conn, ORG, PROJECT, CHILD, parent).await?,
            Relation::Invalid("Related work item not found in this project.")
        );
    }
    assert_eq!(
        validate(&mut conn, ORG, PROJECT, CHILD, CHILD).await?,
        Relation::Invalid("A work item cannot relate to itself.")
    );
    assert_eq!(
        validate(&mut conn, ORG, PROJECT, ANCESTOR, PARENT).await?,
        Relation::Invalid("This relationship would create a cycle.")
    );
    sqlx::query("UPDATE factory_board_items SET parent_board_item_id = $2 WHERE id = $1::uuid")
        .bind(ANCESTOR)
        .bind(PARENT)
        .execute(&mut *conn)
        .await?;
    assert_eq!(
        validate(&mut conn, ORG, PROJECT, CHILD, PARENT).await?,
        Relation::Invalid("The related work item chain contains a cycle.")
    );
    Ok(())
}
