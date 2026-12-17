use std::{env, error::Error, io, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use mastra_embed::{
    local::LocalBge,
    semantic_index::{LocalEmbedderIdentity, SemanticIndexRequest},
};
use mastra_pg::mastra_memory::{self, NewMessage, NewThread, Order};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};
use tower::ServiceExt as _;

use crate::units::{
    DispatchRuntime, Original, ProjectReads,
    factory_mastra_api_agent_controller::test_support::storage_at,
    factory_mastra_api_vector_pg::{VectorPgConfig, VectorPgStore},
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
const AGENT: &str = "semantic-replay-agent";
const SELECTOR: &str = "local/bge-small";
const STORE: &str = "semantic-replay";
const INDEX: &str = "canonical_messages";
const THREAD: &str = "semantic-thread";
const TITLE: &str = "Canonical account thread";
const QUERY: &str = "How do I recover a forgotten password?";
const MATCH: &str = "Reset lost credentials using the account recovery link.";
const DECOY: &str = "Volcanic ash fertilizes distant fields.";
const BEFORE: &str = "2026-01-01T00:00:01.000Z";
const HIT: &str = "2026-01-01T00:00:02.000Z";
const AFTER: &str = "2026-01-01T00:00:03.000Z";
const REQUEST_BUDGET: Duration = Duration::from_secs(15);

pub(super) async fn replay(
    configure_model: impl FnOnce(&mut ProjectReads, &'static str, LocalBge) -> TestResult,
) -> TestResult {
    let prefix = required_path("SCARLETT_PGVECTOR_TEST_PREFIX")?;
    let model = LocalBge::load(
        &required_path("MASTRA_EMBED_MODEL_DIR")?,
        &required_path("MASTRA_EMBED_ORT_DYLIB")?,
    )?;
    let db = ReplayDb::start(ToolPaths::new(
        prefix.join("bin/initdb"),
        prefix.join("bin/pg_ctl"),
    ))
    .await?;
    let mut storage = storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::raw_sql("CREATE SCHEMA vector_ops; CREATE EXTENSION vector SCHEMA vector_ops;")
        .execute(&pool)
        .await?;

    let memory = json!({
        "vector": STORE, "embedder": SELECTOR,
        "options": {"semanticRecall": {
            "indexName": INDEX, "scope": "thread", "topK": 1, "messageRange": 1, "threshold": 0.0
        }}
    });
    let store = open_store(pool.clone()).await?;
    let (match_score, decoy_score) = backfill(&pool, &model, &store, &memory).await?;
    drop(store);
    storage.vector_store = Some(Arc::new(open_store(pool.clone()).await?));
    configure_model(&mut storage, SELECTOR, model)?;
    let (_stop, shutdown) = watch::channel(false);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        Original::Disabled,
        DispatchRuntime::new(pool, shutdown),
    );
    let published = request(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id": AGENT, "name": "Semantic replay", "instructions": "No generation is used.",
            "model": {"provider":"openai","name":"gpt-4o-mini"}, "autoPublish": true,
            "memory": {"type":"inline","config":&memory}
        })),
    )
    .await?;
    assert_eq!(published["status"], "published");
    assert_eq!(published["memory"]["config"], memory);

    let lexical = entry("unindexed-keyword", "user", QUERY, BEFORE);
    let hit = entry("canonical-hit", "assistant", MATCH, HIT);
    let decoy = entry("canonical-decoy", "user", DECOY, AFTER);
    search(
        &router,
        QUERY,
        match_score,
        &hit,
        json!([lexical]),
        json!([decoy]),
    )
    .await?;
    search(&router, DECOY, decoy_score, &decoy, json!([hit]), json!([])).await
}

fn required_path(var: &str) -> TestResult<PathBuf> {
    env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| format!("{var} must name an existing local fixture").into())
}

async fn open_store(pool: PgPool) -> TestResult<VectorPgStore> {
    let config = VectorPgConfig::from_env(|name| match name {
        "SCARLETT_VECTOR_STORE_NAME" => Some(STORE.to_owned()),
        "SCARLETT_VECTOR_SCHEMA" => Some("semantic_get_replay".to_owned()),
        _ => None,
    })
    .map_err(|error| io::Error::other(error.message))?
    .ok_or("missing replay store")?;
    VectorPgStore::open(pool, config)
        .await
        .map_err(|error| io::Error::other(error.message).into())
}

async fn seed_transcripts(pool: &PgPool) -> TestResult {
    for (thread, resource, title) in [
        (THREAD, "local", TITLE),
        ("sibling-thread", "local", "Sibling thread"),
        ("foreign-thread", "different-resource", "Foreign thread"),
    ] {
        let saved = mastra_memory::create_thread(
            pool,
            NewThread {
                id: thread,
                resource_id: resource,
                title,
                metadata: &json!({}),
            },
        )
        .await?;
        assert!(saved.is_some(), "failed to create thread {thread}");
    }
    let content = |text: &str| json!({"format":2, "parts":[{"type":"text","text":text}]}).to_string();
    let query = content(QUERY);
    let hit = content(MATCH);
    let decoy = content(DECOY);
    let message = |id, thread_id, resource_id, role, content, created_at| NewMessage {
        id,
        thread_id,
        resource_id,
        role,
        content,
        created_at: Some(created_at),
    };
    let rows = [
        message("unindexed-keyword", THREAD, "local", "user", query.as_str(), BEFORE),
        message("canonical-hit", THREAD, "local", "assistant", hit.as_str(), HIT),
        message("canonical-decoy", THREAD, "local", "user", decoy.as_str(), AFTER),
        message("sibling-hit", "sibling-thread", "local", "user", query.as_str(), AFTER),
        message(
            "foreign-hit",
            "foreign-thread",
            "different-resource",
            "user",
            query.as_str(),
            AFTER,
        ),
    ];
    mastra_memory::raw::save_messages(pool, &rows).await?;
    Ok(())
}

async fn backfill(
    pool: &PgPool,
    model: &LocalBge,
    store: &VectorPgStore,
    memory: &Value,
) -> TestResult<(f64, f64)> {
    seed_transcripts(pool).await?;
    let request =
        SemanticIndexRequest::from_resolved_memory(memory)?.ok_or("semantic config disabled")?;
    let dimension = model.dimension();
    let identity = LocalEmbedderIdentity::new(SELECTOR, model.embedding_space_sha256(), dimension)?;
    store
        .create_index(&json!({"indexName":INDEX,"dimension":dimension.get(),"metric":"cosine"}))
        .await
        .map_err(|error| io::Error::other(error.message))?;
    store
        .bind_semantic_index(request, identity)
        .await
        .map_err(|error| io::Error::other(error.message))?;

    let mut ids = Vec::new();
    let mut metadata = Vec::new();
    let mut texts = Vec::new();
    for (thread, resource) in [
        (THREAD, "local"),
        ("sibling-thread", "local"),
        ("foreign-thread", "different-resource"),
    ] {
        for row in mastra_memory::list_messages(pool, thread, resource, 0, 3, Order::Asc).await? {
            let id = row["id"].as_str().ok_or("message ID missing")?;
            if id != "unindexed-keyword" {
                ids.push(id.to_owned());
                metadata.push(json!({
                    "message_id":id, "thread_id":thread, "resource_id":resource,
                    "content":"Not canonical", "role":"system", "threadTitle":"Not the thread title"
                }));
                let text = row
                    .pointer("/content/parts/0/text")
                    .and_then(Value::as_str)
                    .ok_or("fixture text missing")?;
                texts.push(text.to_owned());
            }
        }
    }
    assert_eq!(
        ids,
        ["canonical-hit", "canonical-decoy", "sibling-hit", "foreign-hit"]
    );
    let vectors = model.embed(&texts)?;
    let [hit, decoy, sibling, foreign] = vectors.as_slice() else {
        return Err("expected four embedded transcripts".into());
    };
    let queries = model.embed(&[QUERY, DECOY])?;
    let [query, alternate] = queries.as_slice() else {
        return Err("expected two embedded queries".into());
    };
    let match_score = cosine(query, hit);
    let decoy_score = cosine(alternate, decoy);
    assert!(
        match_score > 0.0 && match_score > cosine(query, decoy) + 0.05
            && match_score + 0.01 < cosine(query, sibling)
            && match_score + 0.01 < cosine(query, foreign),
        "fixture must rank the paraphrase above the unrelated in-scope message and below the out-of-scope hits"
    );
    assert!(cosine(alternate, hit) < decoy_score - 0.05);
    store
        .upsert_semantic(
            &json!({"indexName":INDEX,"ids":ids,"metadata":metadata,"vectors":vectors}),
            request,
            identity,
        )
        .await
        .map_err(|error| io::Error::other(error.message))?;
    Ok((match_score, decoy_score))
}

fn cosine(left: &[f64], right: &[f64]) -> f64 {
    fn dot(left: &[f64], right: &[f64]) -> f64 {
        left.iter().zip(right).map(|(a, b)| a * b).sum()
    }
    dot(left, right) / (dot(left, left) * dot(right, right)).sqrt()
}

fn entry(id: &str, role: &str, content: &str, at: &str) -> Value {
    json!({"id": id, "role": role, "content": content, "createdAt": at})
}

async fn search(
    router: &Router,
    query: &str,
    expected_score: f64,
    hit: &Value,
    before: Value,
    after: Value,
) -> TestResult {
    let params = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("agentId", AGENT),
            ("resourceId", "local"),
            ("threadId", THREAD),
            ("searchQuery", query),
            ("limit", "1"),
        ])
        .finish();
    let path = format!("/api/memory/search?{params}");
    let mut response = request(router, Method::GET, &path, None).await?;
    let Some(result) = response.pointer_mut("/results/0").and_then(Value::as_object_mut) else {
        return Err(format!("{query}: expected a projected semantic hit, got {response}").into());
    };
    let score = result
        .remove("score")
        .and_then(|value| value.as_f64())
        .ok_or("missing semantic score")?;
    assert!(
        (score - expected_score).abs() < 0.0001,
        "{query}: cosine score was {score}, expected {expected_score}"
    );
    let mut hit = hit.clone();
    hit["threadId"] = json!(THREAD);
    hit["threadTitle"] = json!(TITLE);
    hit["context"] = json!({"before":before,"after":after});
    assert_eq!(
        response,
        json!({
            "results":[hit], "count":1, "query":query, "searchScope":"thread", "searchType":"semantic"
        })
    );
    Ok(())
}

async fn request(router: &Router, method: Method, uri: &str, body: Option<Value>) -> TestResult<Value> {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost");
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let response = timeout(REQUEST_BUDGET, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(REQUEST_BUDGET, to_bytes(response.into_body(), 65_536)).await??;
    assert_eq!(status, StatusCode::OK, "{uri}: {}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}
