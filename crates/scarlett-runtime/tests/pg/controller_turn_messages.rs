use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use scarlett_runtime::pg::controller_turn_messages::{
    TurnScope, TurnStoreError, load_turn_messages, save_turn_messages,
};
use scarlett_runtime::pg::js_json::parse_js;
use scarlett_runtime::pg::js_value::js_stringify;
use scarlett_runtime::pg::memory_message_save::NewMessage;
use scarlett_runtime::pg::memory_threads::{
    MemoryThreadError, NewMemoryThread, get_thread_by_id, save_thread,
};
use serde_json::Value;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql,
};

const DDL: &str = crate::support::MEMORY_THREADS_SCHEMA;

const THREAD_ID: &str = "live-http-thread";
const RESOURCE_ID: &str = "local";
const THREAD_BASELINE: &str = "2026-12-08T00:00:00.000Z";
const SIGNAL_AT: &str = "2026-12-09T07:53:12.336Z";
const ASSISTANT_AT: &str = "2026-12-09T07:53:12.412Z";
const SCOPE: TurnScope<'static> = TurnScope {
    thread_id: THREAD_ID,
    resource_id: RESOURCE_ID,
};

static DB_SEQ: AtomicUsize = AtomicUsize::new(0);

fn admin_url() -> Result<String, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable local PostgreSQL lab"
    );
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    assert!(
        host == "127.0.0.1" || host == "localhost",
        "SCARLETT_PG_TEST_URL must be a local disposable lab, got {url}"
    );
    Ok(url)
}

async fn fresh_pool() -> Result<PgPool, Box<dyn Error>> {
    let admin_url = admin_url()?;
    let (base, _) = admin_url
        .rsplit_once('/')
        .ok_or("SCARLETT_PG_TEST_URL must be a postgres URL")?;
    let database = format!(
        "scoped_turn_{}_{}",
        std::process::id(),
        DB_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    drop(admin);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&format!("{base}/{database}"))
        .await?;
    raw_sql(DDL).execute(&pool).await?;
    Ok(pool)
}

async fn seed_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), Box<dyn Error>> {
    save_thread(
        pool,
        NewMemoryThread {
            id: thread_id,
            resource_id,
            title: "",
            metadata: None,
            created_at: THREAD_BASELINE,
            updated_at: THREAD_BASELINE,
        },
        None,
    )
    .await?;
    Ok(())
}

async fn thread_updated_at(pool: &PgPool, thread_id: &str) -> Result<String, Box<dyn Error>> {
    get_thread_by_id(pool, thread_id, None)
        .await?
        .map(|thread| thread.updated_at)
        .ok_or_else(|| format!("thread {thread_id} missing").into())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_requires_the_thread_under_the_exact_resource() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let empty = Value::Object(Default::default());

    let other_scope = TurnScope {
        thread_id: THREAD_ID,
        resource_id: "other",
    };
    let other_message = NewMessage {
        id: "turn-other-resource",
        thread_id: Some(THREAD_ID),
        resource_id: Some("other"),
        role: "signal",
        content: &empty,
        created_at: SIGNAL_AT,
        msg_type: Some("user"),
    };
    let moved = save_turn_messages(&pool, other_scope, &[other_message], None).await;
    assert!(matches!(
        moved,
        Err(TurnStoreError::Thread(MemoryThreadError::ResourceMismatch { thread_id }))
            if thread_id == THREAD_ID
    ));

    let unknown_scope = TurnScope {
        thread_id: "missing-thread",
        resource_id: RESOURCE_ID,
    };
    let missing_message = NewMessage {
        id: "turn-missing-thread",
        thread_id: Some("missing-thread"),
        resource_id: Some(RESOURCE_ID),
        role: "signal",
        content: &empty,
        created_at: SIGNAL_AT,
        msg_type: Some("user"),
    };
    let missing = save_turn_messages(&pool, unknown_scope, &[missing_message], None).await;
    assert!(matches!(
        missing,
        Err(TurnStoreError::Thread(MemoryThreadError::NotFound { thread_id }))
            if thread_id == "missing-thread"
    ));

    let untouched = thread_updated_at(&pool, THREAD_ID).await?;
    assert_eq!(
        untouched, THREAD_BASELINE,
        "neither rejection may touch the thread"
    );
    let rows = load_turn_messages(&pool, other_scope).await?;
    assert!(rows.is_empty());
    save_turn_messages(&pool, SCOPE, &[], None).await?;
    let unchanged = thread_updated_at(&pool, THREAD_ID).await?;
    assert_eq!(
        unchanged, THREAD_BASELINE,
        "an empty batch must not touch the thread"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_concurrent_overlapping_batches_commit_without_deadlock()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let first_content = serde_json::json!({ "tag": "b1" });
    let second_content = serde_json::json!({ "tag": "b2" });
    let first_js = parse_js(&serde_json::to_string(&first_content)?)
        .ok_or("first batch content must round-trip")?;
    let second_js = parse_js(&serde_json::to_string(&second_content)?)
        .ok_or("second batch content must round-trip")?;
    let first = vec![
        NewMessage {
            id: "conc-a",
            thread_id: Some(THREAD_ID),
            resource_id: Some(RESOURCE_ID),
            role: "signal",
            content: &first_content,
            created_at: SIGNAL_AT,
            msg_type: Some("user"),
        },
        NewMessage {
            id: "conc-b",
            thread_id: Some(THREAD_ID),
            resource_id: Some(RESOURCE_ID),
            role: "assistant",
            content: &first_content,
            created_at: ASSISTANT_AT,
            msg_type: Some("v2"),
        },
    ];
    let second = vec![
        NewMessage {
            id: "conc-b",
            thread_id: Some(THREAD_ID),
            resource_id: Some(RESOURCE_ID),
            role: "assistant",
            content: &second_content,
            created_at: ASSISTANT_AT,
            msg_type: Some("v2"),
        },
        NewMessage {
            id: "conc-a",
            thread_id: Some(THREAD_ID),
            resource_id: Some(RESOURCE_ID),
            role: "signal",
            content: &second_content,
            created_at: SIGNAL_AT,
            msg_type: Some("user"),
        },
    ];
    let (first_result, second_result) = tokio::join!(
        save_turn_messages(&pool, SCOPE, &first, None),
        save_turn_messages(&pool, SCOPE, &second, None),
    );
    let winner = match (&first_result, &second_result) {
        (Ok(()), Err(TurnStoreError::IdConflict { .. })) => &first,
        (Err(TurnStoreError::IdConflict { .. }), Ok(())) => &second,
        _ => {
            return Err(format!(
                "expected one committed batch and one ID conflict: {first_result:?}, {second_result:?}"
            )
            .into());
        }
    };
    let rows = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(
        rows.len(),
        2,
        "overlapping batches in inverted order must both commit, not deadlock"
    );
    assert_eq!(rows[0].id, "conc-a");
    assert_eq!(rows[1].id, "conc-b");
    for row in &rows {
        assert!(
            row.content == first_js || row.content == second_js,
            "each id must keep one batch's content, got {}",
            js_stringify(&row.content)
        );
    }
    assert_eq!(
        rows[0].content, rows[1].content,
        "the winning batch must be atomic"
    );
    let expected_content = if winner[0].content == first[0].content {
        &first_js
    } else {
        &second_js
    };
    assert!(
        rows.iter().all(|row| row.content == *expected_content),
        "both IDs must retain the one committed batch's payload"
    );
    let before_replay_bump = thread_updated_at(&pool, THREAD_ID).await?;
    let replay_result = save_turn_messages(&pool, SCOPE, winner, None).await;
    replay_result?;
    assert_eq!(
        load_turn_messages(&pool, SCOPE).await?,
        rows,
        "an identical replay of the winning batch must preserve durable rows"
    );
    assert!(
        thread_updated_at(&pool, THREAD_ID).await? >= before_replay_bump,
        "an identical replay is still a successful save"
    );
    let before_bump = thread_updated_at(&pool, THREAD_ID).await?;
    let duplicate = [
        first[0],
        NewMessage {
            id: first[0].id,
            ..second[0]
        },
    ];
    let rejected = save_turn_messages(&pool, SCOPE, &duplicate, None).await;
    assert!(matches!(
        rejected,
        Err(TurnStoreError::DuplicateMessageId { message_id }) if message_id == "conc-a"
    ));
    assert_eq!(
        load_turn_messages(&pool, SCOPE).await?,
        rows,
        "a duplicate ID in one batch must not overwrite a prior row"
    );
    assert_eq!(
        thread_updated_at(&pool, THREAD_ID).await?,
        before_bump,
        "a rejected duplicate-ID batch must not bump the parent thread"
    );
    Ok(())
}
