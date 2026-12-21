use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use scarlett_runtime::pg::controller_turn_messages::{
    TurnScope, TurnStoreError, load_turn_messages, save_turn_messages,
};
use scarlett_runtime::pg::js_json::parse_js;
use scarlett_runtime::pg::js_value::{JsValue, js_stringify, js_text, same_as_json};
use scarlett_runtime::pg::memory_message_save::NewMessage;
use scarlett_runtime::pg::memory_message_write::{MessageUpdate, update_messages};
use scarlett_runtime::pg::memory_messages::MemoryMessage;
use scarlett_runtime::pg::memory_threads::{
    MemoryThreadError, NewMemoryThread, get_thread_by_id, save_thread,
};
use scarlett_runtime::pg::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};
use serde_json::Value;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql,
};

const DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");
const CAPTURE: &str =
    include_str!("../../../../rust/parity/factory-live-controller-http-original.json");

const THREAD_ID: &str = "live-http-thread";
const RESOURCE_ID: &str = "local";
const SIGNAL_ID: &str = "10b31b9d-fc82-49c6-ab9a-215ba56bc22c";
const ASSISTANT_ID: &str = "1e84430a-56c0-4551-ac4a-0e4e34d1754f";
const THREAD_BASELINE: &str = "2026-12-08T00:00:00.000Z";
const SIGNAL_AT: &str = "2026-12-09T07:53:12.336Z";
const ASSISTANT_AT: &str = "2026-12-09T07:53:12.412Z";
const MOVED_RESOURCE: &str = "moved-resource";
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

fn capture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(CAPTURE)?)
}

fn stored_row<'a>(capture: &'a Value, id: &str) -> Result<&'a Value, Box<dyn Error>> {
    capture["storedRows"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["id"].as_str() == Some(id))
        .ok_or_else(|| format!("stored row {id} missing from capture").into())
}

fn transcript_created<'a>(capture: &'a Value, id: &str) -> Result<&'a str, Box<dyn Error>> {
    capture["transcript"]["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|message| message["id"].as_str() == Some(id))
        .and_then(|message| message["createdAt"].as_str())
        .ok_or_else(|| format!("transcript createdAt for {id} missing").into())
}

fn turn_message<'a>(capture: &'a Value, id: &'a str) -> Result<NewMessage<'a>, Box<dyn Error>> {
    let row = stored_row(capture, id)?;
    Ok(NewMessage {
        id,
        thread_id: row["threadId"].as_str(),
        resource_id: row["resourceId"].as_str(),
        role: row["role"].as_str().ok_or("stored row role missing")?,
        content: &row["content"],
        created_at: transcript_created(capture, id)?,
        msg_type: row["type"].as_str(),
    })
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

async fn move_thread_resource(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(r#"UPDATE public.scarlett_threads SET "resourceId" = $2 WHERE id = $1"#)
        .bind(thread_id)
        .bind(resource_id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn seed_message(
    pool: &PgPool,
    id: &str,
    thread_id: &str,
    resource_id: Option<&str>,
    role: &str,
    msg_type: &str,
    created_at: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_messages
               (id, thread_id, content, role, type, "resourceId", "createdAt", "createdAtZ")
           VALUES ($1, $2, '{}'::text, $3, $4, $5, ($6::timestamptz AT TIME ZONE 'UTC'), $6::timestamptz)"#,
    )
    .bind(id)
    .bind(thread_id)
    .bind(role)
    .bind(msg_type)
    .bind(resource_id)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_fence(
    pool: &PgPool,
    run_id: &str,
    generation: i64,
    owner_id: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_memory_run_fences ("runId", generation, "ownerId")
           VALUES ($1, $2, $3)"#,
    )
    .bind(run_id)
    .bind(generation)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn thread_updated_at(pool: &PgPool, thread_id: &str) -> Result<String, Box<dyn Error>> {
    get_thread_by_id(pool, thread_id, None)
        .await?
        .map(|thread| thread.updated_at)
        .ok_or_else(|| format!("thread {thread_id} missing").into())
}

fn js_path<'a>(value: &'a JsValue, keys: &[&str]) -> Option<&'a JsValue> {
    let mut node = value;
    for key in keys {
        node = node.get(key)?;
    }
    Some(node)
}

fn js_part(value: &JsValue, index: usize) -> Option<&JsValue> {
    match value {
        JsValue::Array(items) => items.get(index),
        _ => None,
    }
}

fn consumed_text(message: &MemoryMessage, index: usize) -> Result<String, Box<dyn Error>> {
    let parts = js_path(&message.content, &["parts"]).ok_or("content has no parts")?;
    let part = js_part(parts, index).ok_or("content has no part at index")?;
    match js_path(part, &["text"]) {
        Some(JsValue::Str(units)) => Ok(js_text(units)),
        _ => Err("part text is not a string".into()),
    }
}

fn assert_signal_consumed(message: &MemoryMessage) -> Result<(), Box<dyn Error>> {
    assert_eq!(consumed_text(message, 0)?, "live controller oracle");
    let author = js_path(
        &message.content,
        &["providerMetadata", "scarlett", "author", "id"],
    );
    assert!(
        author.is_some_and(|author| same_as_json(author, &Value::String("local".into()))),
        "signal author must survive as local"
    );
    let signal_id = js_path(&message.content, &["metadata", "signal", "id"]);
    assert!(
        signal_id.is_some_and(|id| same_as_json(id, &Value::String(SIGNAL_ID.into()))),
        "signal metadata must keep its own id"
    );
    let accepted = js_path(&message.content, &["metadata", "signal", "acceptedAt"]);
    assert!(
        accepted
            .is_some_and(|at| same_as_json(at, &Value::String("2026-12-09T07:53:12.322Z".into()))),
        "signal acceptedAt must survive"
    );
    let tokens = js_path(&message.content, &["parts"])
        .and_then(|parts| js_part(parts, 0))
        .and_then(|part| {
            js_path(
                part,
                &["providerMetadata", "scarlett", "tokenEstimate", "tokens"],
            )
        });
    assert!(
        tokens.is_some_and(|tokens| same_as_json(tokens, &Value::from(4))),
        "signal token estimate must survive"
    );
    Ok(())
}

fn assert_assistant_consumed(message: &MemoryMessage) -> Result<(), Box<dyn Error>> {
    assert_eq!(consumed_text(message, 0)?, "oracle:live controller oracle");
    let model = js_path(&message.content, &["metadata", "modelId"]);
    assert!(
        model.is_some_and(|model| same_as_json(model, &Value::String("echo".into()))),
        "assistant metadata must keep modelId echo"
    );
    let provider = js_path(&message.content, &["metadata", "provider"]);
    assert!(
        provider.is_some_and(|provider| {
            same_as_json(provider, &Value::String("live-http-oracle".into()))
        }),
        "assistant metadata must keep provider live-http-oracle"
    );
    let content = js_path(&message.content, &["content"]);
    assert!(
        content.is_some_and(|content| same_as_json(
            content,
            &Value::String("oracle:live controller oracle".into())
        )),
        "assistant content field must survive"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_roundtrips_the_live_capture_rows_in_scope_order() -> Result<(), Box<dyn Error>>
{
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let signal = turn_message(&capture, SIGNAL_ID)?;
    let assistant = turn_message(&capture, ASSISTANT_ID)?;

    save_turn_messages(&pool, SCOPE, &[signal, assistant], None).await?;
    let saved = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].id, SIGNAL_ID);
    assert_eq!(saved[1].id, ASSISTANT_ID);
    assert_eq!(saved[0].created_at, SIGNAL_AT);
    assert_eq!(saved[1].created_at, ASSISTANT_AT);
    for message in &saved {
        assert_eq!(message.thread_id, THREAD_ID);
        assert_eq!(message.resource_id.as_deref(), Some(RESOURCE_ID));
    }
    assert_eq!(saved[0].role, "signal");
    assert_eq!(saved[0].msg_type.as_deref(), Some("user"));
    assert_eq!(saved[1].role, "assistant");
    assert_eq!(saved[1].msg_type.as_deref(), Some("v2"));

    let signal_row = stored_row(&capture, SIGNAL_ID)?;
    let assistant_row = stored_row(&capture, ASSISTANT_ID)?;
    assert_eq!(
        js_stringify(&saved[0].content),
        js_stringify(&JsValue::from(&signal_row["content"])),
        "signal content must survive the round trip byte for byte"
    );
    assert_eq!(
        js_stringify(&saved[1].content),
        js_stringify(&JsValue::from(&assistant_row["content"])),
        "assistant content must survive the round trip byte for byte"
    );
    assert_signal_consumed(&saved[0])?;
    assert_assistant_consumed(&saved[1])?;

    seed_message(
        &pool,
        "foreign-same-thread",
        THREAD_ID,
        Some("other"),
        "signal",
        "user",
        "2026-12-09T07:53:12.000Z",
    )
    .await?;
    seed_message(
        &pool,
        "foreign-other-thread",
        "live-http-thread-2",
        Some(RESOURCE_ID),
        "assistant",
        "v2",
        "2026-12-09T07:53:11.000Z",
    )
    .await?;
    let isolated = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(
        isolated, saved,
        "scoped read must disclose no row from another thread or resource"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_resave_is_idempotent_and_only_success_bumps_the_thread()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let signal = turn_message(&capture, SIGNAL_ID)?;
    let assistant = turn_message(&capture, ASSISTANT_ID)?;

    save_turn_messages(&pool, SCOPE, &[signal, assistant], None).await?;
    let before = load_turn_messages(&pool, SCOPE).await?;
    let first_bump = thread_updated_at(&pool, THREAD_ID).await?;
    assert!(
        first_bump.as_str() > THREAD_BASELINE,
        "a successful save must bump the parent thread: {first_bump}"
    );

    save_turn_messages(&pool, SCOPE, &[signal, assistant, signal], None).await?;
    let after = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(
        after, before,
        "a same-scope re-save must be idempotent with stable timestamps"
    );
    assert_eq!(after[0].created_at, SIGNAL_AT);
    let second_bump = thread_updated_at(&pool, THREAD_ID).await?;
    assert!(
        second_bump >= first_bump,
        "a successful re-save must still bump the parent thread"
    );

    seed_message(
        &pool,
        "turn-elsewhere-id",
        "live-http-thread-2",
        Some("other"),
        "assistant",
        "v2",
        "2026-12-09T07:53:13.000Z",
    )
    .await?;
    let empty = Value::Object(Default::default());
    let elsewhere = NewMessage {
        id: "turn-elsewhere-id",
        thread_id: Some(THREAD_ID),
        resource_id: Some(RESOURCE_ID),
        role: "assistant",
        content: &empty,
        created_at: "2026-12-09T07:53:13.000Z",
        msg_type: Some("v2"),
    };
    let rejected = save_turn_messages(&pool, SCOPE, &[signal, elsewhere], None).await;
    assert!(matches!(
        rejected,
        Err(TurnStoreError::IdOwnedElsewhere { message_id }) if message_id == "turn-elsewhere-id"
    ));
    let untouched = thread_updated_at(&pool, THREAD_ID).await?;
    assert_eq!(
        untouched, second_bump,
        "a rejected batch must not bump the parent thread"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_replay_rejects_conflicting_durable_message_content()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let signal = turn_message(&capture, SIGNAL_ID)?;
    save_turn_messages(&pool, SCOPE, &[signal], None).await?;
    let before = load_turn_messages(&pool, SCOPE).await?;
    let before_bump = thread_updated_at(&pool, THREAD_ID).await?;

    let conflicting_content = serde_json::json!({
        "format": 2,
        "parts": [{"type": "text", "text": "different durable message"}],
    });
    let conflicts = [
        NewMessage {
            content: &conflicting_content,
            ..signal
        },
        NewMessage {
            role: "assistant",
            ..signal
        },
        NewMessage {
            msg_type: Some("unexpected"),
            ..signal
        },
        NewMessage {
            created_at: "2026-12-09T07:53:12.337Z",
            ..signal
        },
    ];
    for conflict in conflicts {
        let result = save_turn_messages(&pool, SCOPE, &[conflict], None).await;
        assert!(matches!(
            result,
            Err(TurnStoreError::IdConflict { message_id }) if message_id == SIGNAL_ID
        ));
        assert_eq!(load_turn_messages(&pool, SCOPE).await?, before);
        assert_eq!(thread_updated_at(&pool, THREAD_ID).await?, before_bump);
    }

    save_turn_messages(&pool, SCOPE, &[signal], None).await?;
    assert_eq!(load_turn_messages(&pool, SCOPE).await?, before);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_rejects_foreign_ids_and_scope_escapes_without_writing()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_thread(&pool, "live-http-thread-2", "other").await?;
    let capture = capture()?;
    let signal = turn_message(&capture, SIGNAL_ID)?;
    save_turn_messages(&pool, SCOPE, &[signal], None).await?;

    seed_message(
        &pool,
        "turn-foreign-id",
        "live-http-thread-2",
        Some("other"),
        "assistant",
        "v2",
        "2026-12-09T07:53:13.000Z",
    )
    .await?;
    let empty = Value::Object(Default::default());
    let batch = [
        NewMessage {
            id: "turn-new-in-scope",
            thread_id: Some(THREAD_ID),
            resource_id: Some(RESOURCE_ID),
            role: "assistant",
            content: &empty,
            created_at: "2026-12-09T07:53:14.000Z",
            msg_type: Some("v2"),
        },
        NewMessage {
            id: "turn-foreign-id",
            thread_id: Some(THREAD_ID),
            resource_id: Some(RESOURCE_ID),
            role: "assistant",
            content: &empty,
            created_at: "2026-12-09T07:53:13.000Z",
            msg_type: Some("v2"),
        },
    ];
    let rejected = save_turn_messages(&pool, SCOPE, &batch, None).await;
    assert!(matches!(
        rejected,
        Err(TurnStoreError::IdOwnedElsewhere { message_id }) if message_id == "turn-foreign-id"
    ));
    let rows = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(
        rows.len(),
        1,
        "the whole batch must be rejected, not partially written"
    );
    assert_eq!(rows[0].id, SIGNAL_ID);

    let escape = NewMessage {
        id: "turn-scope-escape",
        thread_id: Some(THREAD_ID),
        resource_id: Some("other"),
        role: "signal",
        content: &empty,
        created_at: "2026-12-09T07:53:15.000Z",
        msg_type: Some("user"),
    };
    let rejected = save_turn_messages(&pool, SCOPE, &[escape], None).await;
    assert!(matches!(
        rejected,
        Err(TurnStoreError::InputScopeMismatch { message_id, thread_id, resource_id })
            if message_id == "turn-scope-escape"
                && thread_id == THREAD_ID
                && resource_id == "other"
    ));
    let rows = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(rows.len(), 1);
    Ok(())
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
async fn scoped_turn_honours_the_run_fence_like_every_other_write() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_fence(&pool, "run-1", 5, "owner-a").await?;
    let capture = capture()?;
    let signal = turn_message(&capture, SIGNAL_ID)?;

    let stale = RunWriteFence {
        run_id: "run-1",
        generation: 4,
        owner_id: "owner-a",
    };
    let rejected = save_turn_messages(&pool, SCOPE, &[signal], Some(stale)).await;
    let Err(TurnStoreError::Thread(MemoryThreadError::Fence(WorkflowWriteFenceError::Conflict {
        operation,
        ..
    }))) = rejected
    else {
        return Err(format!("expected a fence conflict, got {rejected:?}").into());
    };
    assert_eq!(operation, "saveTurnMessages");
    let rows = load_turn_messages(&pool, SCOPE).await?;
    assert!(rows.is_empty(), "a rejected fence must write nothing");
    assert_eq!(
        thread_updated_at(&pool, THREAD_ID).await?,
        THREAD_BASELINE,
        "a rejected fence must not bump the thread"
    );

    let current = RunWriteFence {
        run_id: "run-1",
        generation: 5,
        owner_id: "owner-a",
    };
    save_turn_messages(&pool, SCOPE, &[signal], Some(current)).await?;
    let rows = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, SIGNAL_ID);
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

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_suppresses_stale_owner_rows_and_rolls_back_failed_ownership()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let signal = turn_message(&capture, SIGNAL_ID)?;
    save_turn_messages(&pool, SCOPE, &[signal], None).await?;
    let scoped = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(scoped.len(), 1);

    move_thread_resource(&pool, THREAD_ID, MOVED_RESOURCE).await?;
    let stale = load_turn_messages(&pool, SCOPE).await?;
    assert!(
        stale.is_empty(),
        "rows left under the old resource must be suppressed once the thread moves"
    );

    let rolled_back = NewMessage {
        id: "turn-rolled-back",
        thread_id: Some(THREAD_ID),
        resource_id: Some(RESOURCE_ID),
        role: "assistant",
        content: &Value::Object(Default::default()),
        created_at: ASSISTANT_AT,
        msg_type: Some("v2"),
    };
    let rejected = save_turn_messages(&pool, SCOPE, &[rolled_back], None).await;
    assert!(matches!(
        rejected,
        Err(TurnStoreError::Thread(MemoryThreadError::ResourceMismatch { thread_id }))
            if thread_id == THREAD_ID
    ));

    move_thread_resource(&pool, THREAD_ID, RESOURCE_ID).await?;
    let rows = load_turn_messages(&pool, SCOPE).await?;
    assert_eq!(
        rows.len(),
        1,
        "a failed final ownership check must roll back the message upserts"
    );
    assert_eq!(rows[0].id, SIGNAL_ID);

    move_thread_resource(&pool, THREAD_ID, MOVED_RESOURCE).await?;
    update_messages(
        &pool,
        &[MessageUpdate {
            id: SIGNAL_ID,
            thread_id: None,
            resource_id: Some(MOVED_RESOURCE),
            role: None,
            content: None,
        }],
        None,
    )
    .await?;
    let moved_scope = TurnScope {
        thread_id: THREAD_ID,
        resource_id: MOVED_RESOURCE,
    };
    let moved = load_turn_messages(&pool, moved_scope).await?;
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].id, SIGNAL_ID);
    let scoped = load_turn_messages(&pool, SCOPE).await?;
    assert!(scoped.is_empty());
    Ok(())
}
