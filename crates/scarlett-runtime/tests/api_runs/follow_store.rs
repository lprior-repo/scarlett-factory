use crate::follow_support::{append, dense, finish, not_found};
use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{
    FailureReason, FollowFrom, ItemBody, RunStatus, Scope, Signals, delete, follow, read_page,
    start, stream_head, Deletion,
};
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn another_project_or_organisation_sees_a_missing_run() -> TestResult {
    let pool = pool().await?;
    let mine = scope("demo")?;
    let run = start(&pool, &mine, request("a", "A")).await?;
    append(&pool, run.id, 0, "p", 0, 2).await?;
    let signals = Signals::silent();
    let config = scarlett_runtime::api_runs::FollowConfig::default();
    let absent = Uuid::new_v4();
    for other in [scope("other")?, Scope::new("rival", "demo")?] {
        for id in [run.id, absent] {
            assert!(not_found(read_page(&pool, &other, id, 0, 10).await));
            assert!(not_found(stream_head(&pool, &other, id).await));
            assert!(not_found(
                follow(&pool, &signals, &other, id, FollowFrom::After(0), config).await
            ));
        }
    }
    assert_eq!(read_page(&pool, &mine, run.id, 0, 10).await?.items.len(), 3);
    Ok(())
}

#[tokio::test]
async fn every_flow_status_change_becomes_one_lifecycle_item() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let cases = [
        ("success", RunStatus::Succeeded),
        ("failed", RunStatus::Failed(FailureReason::WorkflowError)),
        ("cancelled", RunStatus::Failed(FailureReason::Cancelled)),
        ("halted", RunStatus::Failed(FailureReason::Terminated)),
    ];
    for (index, (flow, expected)) in cases.into_iter().enumerate() {
        let run = start(&pool, &scope, request(&format!("k{index}"), "K")).await?;
        finish(&pool, run.id, flow).await?;
        let page = read_page(&pool, &scope, run.id, 0, 10).await?;
        assert_eq!(page.items.len(), 2);
        assert!(dense(&page.items, 1));
        assert_eq!(
            page.items.first().map(|item| &item.body),
            Some(&ItemBody::Lifecycle { status: RunStatus::Running })
        );
        assert_eq!(
            page.items.last().map(|item| &item.body),
            Some(&ItemBody::Lifecycle { status: expected })
        );
    }
    Ok(())
}

#[tokio::test]
async fn records_written_after_the_status_update_in_one_transaction_precede_its_lifecycle_item() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE flow.run SET status = 'success', finished_at = now() WHERE run_id = $1")
        .bind(run.id)
        .execute(&mut *tx)
        .await?;
    let records: Vec<scarlett_runtime::flow::store::types::Record> = (0..3)
        .map(|n| scarlett_runtime::flow::store::types::Record {
            origin: "host".to_owned(),
            body: format!("{{\"i\":{n}}}"),
        })
        .collect();
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body)
         VALUES ($1, 0, 0, 3, $2)",
    )
    .bind(run.id)
    .bind(scarlett_runtime::flow::store::codec::encode(&records)?)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let page = read_page(&pool, &scope, run.id, 0, 10).await?;
    let kinds: Vec<bool> = page
        .items
        .iter()
        .map(|item| matches!(item.body, ItemBody::Lifecycle { .. }))
        .collect();
    assert_eq!(kinds, vec![true, false, false, false, true]);
    Ok(())
}

#[tokio::test]
async fn pages_never_repeat_or_skip_an_item_across_batch_boundaries() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    let mut first = 0;
    for size in [1, 5, 2, 7, 3] {
        append(&pool, run.id, first, "g", usize::try_from(first)?, size).await?;
        first += i64::try_from(size)?;
    }
    let mut seen = Vec::new();
    let mut after = 0;
    loop {
        let page = read_page(&pool, &scope, run.id, after, 3).await?;
        assert!(page.items.len() <= 3);
        if let Some(last) = page.items.last() {
            after = last.seq;
        }
        seen.extend(page.items);
        if !page.has_more {
            break;
        }
    }
    assert_eq!(seen.len(), 19);
    assert!(dense(&seen, 1));
    let beyond = read_page(&pool, &scope, run.id, 500, 3).await?;
    assert!(beyond.items.is_empty() && !beyond.has_more);
    assert_eq!(beyond.head, 19);
    Ok(())
}

#[tokio::test]
async fn runs_recorded_before_the_stream_existed_get_sequences_on_attach() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    let other = start(&pool, &scope, request("b", "B")).await?;
    append(&pool, run.id, 0, "o", 0, 2).await?;
    append(&pool, run.id, 2, "o", 2, 3).await?;
    finish(&pool, run.id, "success").await?;
    sqlx::query("DROP TRIGGER scarlett_api_run_stream_records ON flow.record")
        .execute(&pool)
        .await?;
    sqlx::query("TRUNCATE public.scarlett_api_run_stream, public.scarlett_api_run_stream_head")
        .execute(&pool)
        .await?;
    sqlx::query("SELECT public.scarlett_api_run_stream_attach()")
        .execute(&pool)
        .await?;
    let page = read_page(&pool, &scope, run.id, 0, 50).await?;
    assert_eq!(page.items.len(), 7);
    assert!(dense(&page.items, 1));
    assert_eq!(page.head, 7);
    assert!(matches!(
        page.items.last().map(|item| &item.body),
        Some(ItemBody::Lifecycle { status: RunStatus::Succeeded })
    ));
    assert_eq!(read_page(&pool, &scope, other.id, 0, 50).await?.items.len(), 1);
    append(&pool, other.id, 0, "n", 0, 1).await?;
    let after = read_page(&pool, &scope, other.id, 0, 50).await?;
    assert_eq!(after.items.len(), 2);
    assert!(dense(&after.items, 1));
    let mut closed = follow(
        &pool,
        &Signals::silent(),
        &scope,
        run.id,
        FollowFrom::After(0),
        scarlett_runtime::api_runs::FollowConfig {
            poll: Duration::from_millis(50),
            ..Default::default()
        },
    )
    .await?;
    let mut count = 0;
    while closed.next().await?.is_some() {
        count += 1;
    }
    assert_eq!(count, 7);
    Ok(())
}

#[tokio::test]
async fn deleting_a_run_removes_its_stream() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    append(&pool, run.id, 0, "d", 0, 2).await?;
    finish(&pool, run.id, "success").await?;
    assert_eq!(delete(&pool, &scope, run.id, false).await?, Deletion::Deleted);
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM public.scarlett_api_run_stream WHERE run_id = $1)
              + (SELECT count(*) FROM public.scarlett_api_run_stream_head WHERE run_id = $1)",
    )
    .bind(run.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rows, 0);
    assert!(not_found(read_page(&pool, &scope, run.id, 0, 10).await));
    Ok(())
}

#[tokio::test]
async fn page_limits_are_clamped() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    append(&pool, run.id, 0, "c", 0, 3).await?;
    let zero = read_page(&pool, &scope, run.id, 0, 0).await?;
    assert_eq!(zero.items.len(), 1, "limit 0 clamps to 1");
    assert!(zero.has_more);
    let huge = read_page(&pool, &scope, run.id, 0, 5000).await?;
    assert!(huge.items.len() <= 1000, "limit 5000 clamps to 1000");
    assert_eq!(read_page(&pool, &scope, run.id, 0, 1000).await?.items.len(), 4);
    Ok(())
}

#[tokio::test]
async fn an_empty_run_has_head_zero_and_nothing_to_replay() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let run = start(&pool, &scope, request("a", "A")).await?;
    sqlx::query("DELETE FROM public.scarlett_api_run_stream WHERE run_id = $1")
        .bind(run.id)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_api_run_stream_head WHERE run_id = $1")
        .bind(run.id)
        .execute(&pool)
        .await?;
    assert_eq!(stream_head(&pool, &scope, run.id).await?, 0);
    let page = read_page(&pool, &scope, run.id, 0, 10).await?;
    assert_eq!(page.head, 0);
    assert!(page.items.is_empty() && !page.has_more);
    let mut following = follow(
        &pool,
        &Signals::silent(),
        &scope,
        run.id,
        FollowFrom::Head,
        scarlett_runtime::api_runs::FollowConfig::default(),
    )
    .await?;
    append(&pool, run.id, 0, "e", 0, 1).await?;
    let first = tokio::time::timeout(Duration::from_secs(20), following.next()).await??;
    assert_eq!(first.map(|item| item.seq), Some(1));
    Ok(())
}

#[tokio::test]
async fn stream_items_are_scoped_to_the_callers_project() -> TestResult {
    let pool = pool().await?;
    let mine = scope("demo")?;
    let theirs = scope("other")?;
    let run = start(&pool, &mine, request("a", "A")).await?;
    append(&pool, run.id, 0, "s", 0, 2).await?;
    assert!(not_found(read_page(&pool, &theirs, run.id, 0, 10).await));
    assert!(not_found(read_page(&pool, &theirs, run.id, 1, 10).await));
    assert_eq!(read_page(&pool, &mine, run.id, 0, 10).await?.items.len(), 3);
    Ok(())
}

#[tokio::test]
async fn deleting_a_run_while_followed_ends_the_stream_with_a_typed_end() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::listen(&pool);
    let run = start(&pool, &scope, request("a", "A")).await?;
    finish(&pool, run.id, "success").await?;
    let mut following = follow(
        &pool,
        &signals,
        &scope,
        run.id,
        FollowFrom::After(2),
        scarlett_runtime::api_runs::FollowConfig {
            poll: Duration::from_millis(50),
            ..Default::default()
        },
    )
    .await?;
    delete(&pool, &scope, run.id, false).await?;
    let end = tokio::time::timeout(Duration::from_secs(5), following.next()).await?;
    assert!(matches!(
        end,
        Err(scarlett_runtime::api_runs::FollowEnd::Deleted) | Ok(None)
    ));
    Ok(())
}
