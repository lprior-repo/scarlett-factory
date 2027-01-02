use std::error::Error;

use axum::{body::to_bytes, http::HeaderMap, http::StatusCode};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::Value;
use sqlx::PgPool;

use super::listing::{PAGE_SIZE, collection};
use crate::units::contract::agent_api::stored_scope::test_support;

type TestError = Box<dyn Error + Send + Sync>;

async fn fixture() -> Result<(ReplayDb, PgPool), TestError> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    test_support::scope_raw_inserts(&storage.pool).await?;
    Ok((db, storage.pool))
}

async fn seed(pool: &PgPool, count: i32) -> Result<(), TestError> {
    sqlx::query(
        "INSERT INTO scarlett_agents (id,status,\"authorId\",visibility,\"createdAt\",\"updatedAt\") SELECT 'stored-list-' || lpad(i::text,3,'0'),'published','local','private',TIMESTAMP '2024-01-01 00:00:00' + i * INTERVAL '1 second',TIMESTAMP '2024-01-01 00:00:00' + i * INTERVAL '1 second' FROM generate_series(1,$1) AS i",
    )
    .bind(count)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO scarlett_agents (id,status,\"authorId\",visibility,\"createdAt\",\"updatedAt\") VALUES ('stored-list-draft','draft','local','private',TIMESTAMP '2024-01-02',TIMESTAMP '2024-01-02'),('stored-list-foreign','published','another-user','private',TIMESTAMP '2024-01-03',TIMESTAMP '2024-01-03'),('code-agent','published','local','private',TIMESTAMP '2024-01-04',TIMESTAMP '2024-01-04')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn listing(pool: &PgPool) -> Result<Value, TestError> {
    listing_response(collection(pool, &test_support::scope(), None, &HeaderMap::new()).await).await
}

async fn listing_query(pool: &PgPool, query: &str) -> Result<Value, TestError> {
    listing_response(collection(pool, &test_support::scope(), Some(query), &HeaderMap::new()).await)
        .await
}

async fn seed_status_agent(
    pool: &PgPool,
    id: &str,
    status: &str,
    author: &str,
) -> Result<(), TestError> {
    let version_id = format!("{id}-version");
    sqlx::query(
        "INSERT INTO scarlett_agents (id,status,\"activeVersionId\",\"authorId\",visibility,\"createdAt\",\"updatedAt\") VALUES ($1,$2,$3,$4,'private',TIMESTAMP '2024-02-01',TIMESTAMP '2024-02-01')",
    )
    .bind(id)
    .bind(status)
    .bind(&version_id)
    .bind(author)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO scarlett_agent_versions (id,\"agentId\",\"versionNumber\",name,instructions,model,\"createdAt\") VALUES ($1,$2,1,$3,$4,$5,TIMESTAMP '2024-02-01')",
    )
    .bind(&version_id)
    .bind(id)
    .bind(format!("{id} config"))
    .bind(format!("instructions for {id}"))
    .bind(serde_json::json!({"provider":"test-provider","model":"test-model"}))
    .execute(pool)
    .await?;
    Ok(())
}

async fn bad_listing_query(pool: &PgPool, query: &str) -> Result<(), TestError> {
    let response = collection(pool, &test_support::scope(), Some(query), &HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    Ok(())
}

async fn listing_response(response: axum::response::Response) -> Result<Value, TestError> {
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1_048_576).await?;
    Ok(serde_json::from_slice(&body)?)
}

#[tokio::test]
async fn stored_agent_list_filters_explicit_status_and_defaults_to_published()
-> Result<(), TestError> {
    let (_db, pool) = fixture().await?;

    for status in ["draft", "published", "archived"] {
        seed_status_agent(&pool, &format!("status-{status}-owned"), status, "local").await?;
        seed_status_agent(
            &pool,
            &format!("status-{status}-foreign"),
            status,
            "another-user",
        )
        .await?;
    }

    let default_results = listing(&pool).await?;
    assert_eq!(default_results["total"], 1);
    assert_eq!(default_results["agents"].as_array().map(Vec::len), Some(1));
    assert_eq!(default_results["agents"][0]["id"], "status-published-owned");
    assert_eq!(
        default_results["agents"][0]["instructions"],
        "instructions for status-published-owned"
    );
    assert_eq!(
        default_results["agents"][0]["model"]["provider"],
        "test-provider"
    );

    for (status, expected_total) in [("draft", 1), ("published", 1), ("archived", 1)] {
        let results = listing_query(&pool, &format!("status={status}")).await?;
        assert_eq!(results["total"], expected_total, "status={status}");
        let agents = results["agents"]
            .as_array()
            .ok_or("agents must be an array")?;
        assert_eq!(agents.len(), expected_total as usize, "status={status}");
        for agent in agents {
            assert_eq!(agent["status"], status);
            assert_eq!(agent["authorId"], "local");
        }
        let configured = agents
            .iter()
            .find(|agent| agent["id"] == format!("status-{status}-owned"))
            .ok_or("owned status agent missing")?;
        assert_eq!(
            configured["instructions"],
            format!("instructions for status-{status}-owned")
        );
        assert_eq!(configured["model"]["provider"], "test-provider");
    }

    bad_listing_query(&pool, "status=invalid").await?;
    Ok(())
}

#[tokio::test]
async fn stored_agent_list_is_bounded_ordered_and_counts_only_eligible_agents()
-> Result<(), TestError> {
    let (_db, pool) = fixture().await?;

    seed(&pool, 0).await?;
    let empty = listing(&pool).await?;
    assert_eq!(empty["agents"].as_array().map(Vec::len), Some(0));
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["hasMore"], false);

    sqlx::query("TRUNCATE scarlett_agents CASCADE")
        .execute(&pool)
        .await?;
    seed(&pool, PAGE_SIZE as i32).await?;
    let exact_page = listing(&pool).await?;
    assert_eq!(exact_page["agents"].as_array().map(Vec::len), Some(100));
    assert_eq!(exact_page["total"], 100);
    assert_eq!(exact_page["agents"][0]["id"], "stored-list-100");
    assert_eq!(exact_page["agents"][99]["id"], "stored-list-001");
    assert_eq!(exact_page["hasMore"], false);

    sqlx::query("TRUNCATE scarlett_agents CASCADE")
        .execute(&pool)
        .await?;
    seed(&pool, PAGE_SIZE as i32 + 1).await?;
    let over_page = listing(&pool).await?;
    assert_eq!(over_page["agents"].as_array().map(Vec::len), Some(100));
    assert_eq!(over_page["total"], 101);
    assert_eq!(over_page["agents"][0]["id"], "stored-list-101");
    assert_eq!(over_page["agents"][99]["id"], "stored-list-002");
    assert_eq!(over_page["hasMore"], true);

    let first_page = listing_query(&pool, "page=0&perPage=2").await?;
    assert_eq!(first_page["total"], 101);
    assert_eq!(first_page["page"], 0);
    assert_eq!(first_page["perPage"], 2);
    assert_eq!(first_page["hasMore"], true);
    assert_eq!(first_page["agents"].as_array().map(Vec::len), Some(2));
    assert_eq!(first_page["agents"][0]["id"], "stored-list-101");
    assert_eq!(first_page["agents"][1]["id"], "stored-list-100");

    let second_page = listing_query(&pool, "page=1&perPage=2").await?;
    assert_eq!(second_page["total"], 101);
    assert_eq!(second_page["page"], 1);
    assert_eq!(second_page["perPage"], 2);
    assert_eq!(second_page["hasMore"], true);
    assert_eq!(second_page["agents"].as_array().map(Vec::len), Some(2));
    assert_eq!(second_page["agents"][0]["id"], "stored-list-099");
    assert_eq!(second_page["agents"][1]["id"], "stored-list-098");

    for query in [
        "page=not-int",
        "perPage=0",
        "page=-1",
        "page=9007199254740991&perPage=9007199254740991",
    ] {
        bad_listing_query(&pool, query).await?;
    }
    Ok(())
}

#[tokio::test]
async fn stored_agent_list_matches_agent_builder_visibility_order_and_favorites()
-> Result<(), TestError> {
    let (_db, pool) = fixture().await?;
    for (index, (id, author, visibility, metadata)) in [
        ("filter-owned", "local", "private", r#"{"team":"blue"}"#),
        ("filter-public", "local", "public", r#"{"team":"red"}"#),
        (
            "filter-foreign-private",
            "another-user",
            "private",
            r#"{"team":"blue"}"#,
        ),
        (
            "filter-foreign-public",
            "another-user",
            "public",
            r#"{"team":"blue"}"#,
        ),
        ("filter-legacy", "", "", r#"{"team":"blue"}"#),
    ]
    .into_iter()
    .enumerate()
    {
        let author = (!author.is_empty()).then_some(author);
        let visibility = (!visibility.is_empty()).then_some(visibility);
        sqlx::query("INSERT INTO scarlett_agents (id,status,\"authorId\",visibility,metadata,\"createdAt\",\"updatedAt\") VALUES ($1,'published',$2,$3,$4::jsonb,TIMESTAMP '2024-03-01' + $5 * INTERVAL '1 day',TIMESTAMP '2024-03-01' + $5 * INTERVAL '1 day')")
            .bind(id)
            .bind(author)
            .bind(visibility)
            .bind(metadata)
            .bind(index as i32)
            .execute(&pool)
            .await?;
    }
    sqlx::query(
        "UPDATE scarlett_agents SET \"updatedAt\"=TIMESTAMP '2024-03-08' WHERE id='filter-public'",
    )
    .execute(&pool)
    .await?;

    let default_results = listing(&pool).await?;
    assert_eq!(default_results["total"], 4);
    let ids: Vec<_> = default_results["agents"]
        .as_array()
        .ok_or("agents must be an array")?
        .iter()
        .map(|agent| agent["id"].as_str().unwrap_or_default())
        .collect();
    assert!(!ids.contains(&"filter-foreign-private"));

    let own = listing_query(&pool, "authorId=local").await?;
    assert_eq!(own["total"], 2);
    let foreign = listing_query(&pool, "authorId=another-user").await?;
    assert_eq!(foreign["total"], 1);
    assert_eq!(foreign["agents"][0]["id"], "filter-foreign-public");
    let public = listing_query(&pool, "visibility=public").await?;
    assert_eq!(public["total"], 3);
    let metadata = listing_query(&pool, "metadata=%7B%22team%22%3A%22blue%22%7D").await?;
    assert_eq!(metadata["total"], 3);

    let ordered = listing_query(
        &pool,
        "orderBy%5Bfield%5D=updatedAt&orderBy%5Bdirection%5D=ASC&perPage=2&page=0",
    )
    .await?;
    assert_eq!(ordered["agents"][0]["id"], "filter-owned");
    assert_eq!(ordered["hasMore"], true);

    sqlx::query("INSERT INTO scarlett_favorites (\"userId\",\"entityType\",\"entityId\",\"createdAt\") VALUES ('local','agent','filter-owned',TIMESTAMP '2024-03-03'),('pinned-user','agent','filter-public',TIMESTAMP '2024-03-03')")
        .execute(&pool)
        .await?;
    let favorites = listing_query(&pool, "favoritedOnly=true").await?;
    assert_eq!(favorites["total"], 1);
    assert_eq!(favorites["agents"][0]["id"], "filter-owned");
    assert_eq!(favorites["agents"][0]["isFavorited"], true);
    let pinned = listing_query(&pool, "favoritedOnly=true&pinFavoritedFor=pinned-user").await?;
    assert_eq!(pinned["total"], 1);
    assert_eq!(pinned["agents"][0]["id"], "filter-public");
    assert_eq!(pinned["agents"][0]["isFavorited"], false);
    let default_favorite_flag = listing_query(&pool, "authorId=local").await?;
    assert_eq!(
        default_favorite_flag["agents"][0]["isFavorited"].is_boolean(),
        true
    );

    for query in [
        "favoritedOnly=invalid",
        "visibility=private",
        "metadata=not-json",
        "orderBy%5Bfield%5D=id%3Bdrop-table",
        "orderBy%5Bdirection%5D=sideways",
        "authorId=local&authorId=another-user",
    ] {
        bad_listing_query(&pool, query).await?;
    }
    Ok(())
}
