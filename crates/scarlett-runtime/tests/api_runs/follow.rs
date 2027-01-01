use crate::follow_support::{WAIT, append, body_of, config, dense, drain, finish, tagged};
use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{
    FollowConfig, FollowEnd, FollowFrom, ItemBody, RunStatus, Signals, follow, read_page, start,
};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(50);

#[tokio::test]
async fn replay_then_live_has_no_gap_and_no_duplicate() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::listen(&pool);
    let run = start(&pool, &scope, request("a", "A")).await?;
    for batch in 0..10 {
        append(&pool, run.id, batch * 3, "w", usize::try_from(batch * 3)?, 3).await?;
    }
    let writer = {
        let pool = pool.clone();
        let id = run.id;
        tokio::spawn(async move {
            for batch in 10..60 {
                append(&pool, id, batch * 3, "w", usize::try_from(batch * 3)?, 3).await?;
                tokio::task::yield_now().await;
            }
            finish(&pool, id, "success").await?;
            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
        })
    };
    let mut following =
        follow(&pool, &signals, &scope, run.id, FollowFrom::After(0), config(POLL)).await?;
    let items = drain(&mut following).await?;
    writer.await?.map_err(|error| error.to_string())?;
    assert_eq!(items.len(), 1 + 180 + 1);
    assert!(dense(&items, 1));
    assert_eq!(tagged(&items, "w"), (0..180).collect::<Vec<u64>>());
    assert!(matches!(
        items.last().map(|item| &item.body),
        Some(ItemBody::Lifecycle {
            status: RunStatus::Succeeded
        })
    ));
    Ok(())
}

#[tokio::test]
async fn two_writers_to_two_runs_keep_their_own_dense_sequences() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::listen(&pool);
    let first = start(&pool, &scope, request("a", "A")).await?;
    let second = start(&pool, &scope, request("b", "B")).await?;
    let mut writers = Vec::new();
    for (run, tag) in [(first.id, "a"), (second.id, "b")] {
        let pool = pool.clone();
        writers.push(tokio::spawn(async move {
            for batch in 0..40_i64 {
                append(&pool, run, batch * 2, tag, usize::try_from(batch * 2)?, 2).await?;
            }
            finish(&pool, run, "success").await?;
            Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
        }));
    }
    let mut a = follow(&pool, &signals, &scope, first.id, FollowFrom::After(0), config(POLL)).await?;
    let mut b = follow(&pool, &signals, &scope, second.id, FollowFrom::After(0), config(POLL)).await?;
    let (a_items, b_items) = (drain(&mut a).await?, drain(&mut b).await?);
    for writer in writers {
        writer.await?.map_err(|error| error.to_string())?;
    }
    for (items, mine, other) in [(&a_items, "a", "b"), (&b_items, "b", "a")] {
        assert_eq!(items.len(), 82);
        assert!(dense(items, 1));
        assert_eq!(tagged(items, mine), (0..80).collect::<Vec<u64>>());
        assert!(tagged(items, other).is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn reconnecting_by_sequence_continues_exactly_after_the_last_item() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::silent();
    let run = start(&pool, &scope, request("a", "A")).await?;
    for batch in 0..5_i64 {
        append(&pool, run.id, batch * 4, "r", usize::try_from(batch * 4)?, 4).await?;
    }
    finish(&pool, run.id, "success").await?;
    let mut first = follow(&pool, &signals, &scope, run.id, FollowFrom::After(0), config(POLL)).await?;
    let mut seen = Vec::new();
    for _ in 0..7 {
        seen.extend(tokio::time::timeout(WAIT, first.next()).await??);
    }
    drop(first);
    let last = seen.last().map(|item| item.seq).ok_or("nothing read")?;
    assert_eq!(last, 7);
    let mut second =
        follow(&pool, &signals, &scope, run.id, FollowFrom::After(last), config(POLL)).await?;
    seen.extend(drain(&mut second).await?);
    let whole = read_page(&pool, &scope, run.id, 0, 100).await?;
    assert_eq!(seen, whole.items);
    assert_eq!(seen.len(), 22);
    assert!(dense(&seen, 1));
    Ok(())
}

#[tokio::test]
async fn a_lost_signal_only_delays_delivery() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let silent = Signals::silent();
    let run = start(&pool, &scope, request("a", "A")).await?;
    let mut following =
        follow(&pool, &silent, &scope, run.id, FollowFrom::After(1), config(POLL)).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    append(&pool, run.id, 0, "s", 0, 1).await?;
    let item = tokio::time::timeout(Duration::from_secs(5), following.next())
        .await??
        .ok_or("stream ended")?;
    assert_eq!(item.seq, 2);
    assert_eq!(body_of(&item).map(|body| body["tag"].clone()), Some("s".into()));
    Ok(())
}

#[tokio::test]
async fn a_commit_signal_wakes_the_follower_long_before_the_fallback_check() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::listen(&pool);
    let run = start(&pool, &scope, request("a", "A")).await?;
    let mut following = follow(
        &pool,
        &signals,
        &scope,
        run.id,
        FollowFrom::After(1),
        config(Duration::from_secs(300)),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    append(&pool, run.id, 0, "s", 0, 1).await?;
    let item = tokio::time::timeout(Duration::from_secs(5), following.next())
        .await??
        .ok_or("stream ended")?;
    assert_eq!(item.seq, 2);
    Ok(())
}

#[tokio::test]
async fn a_slow_reader_is_disconnected_and_resumes_by_sequence() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::silent();
    let run = start(&pool, &scope, request("a", "A")).await?;
    append(&pool, run.id, 0, "x", 0, 30).await?;
    finish(&pool, run.id, "success").await?;
    let slow = FollowConfig {
        buffer: 2,
        batch: 4,
        poll: POLL,
        stall: Duration::from_millis(150),
    };
    let mut following = follow(&pool, &signals, &scope, run.id, FollowFrom::After(0), slow).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut got = Vec::new();
    let end = loop {
        match tokio::time::timeout(WAIT, following.next()).await? {
            Ok(Some(item)) => got.push(item),
            Ok(None) => return Err("stream ended cleanly".into()),
            Err(end) => break end,
        }
    };
    assert_eq!(end, FollowEnd::SlowReader);
    assert!(got.len() <= 3 && !got.is_empty());
    assert!(dense(&got, 1));
    let last = got.last().map(|item| item.seq).ok_or("nothing delivered")?;
    let mut resumed = follow(
        &pool,
        &signals,
        &scope,
        run.id,
        FollowFrom::After(last),
        config(POLL),
    )
    .await?;
    got.extend(drain(&mut resumed).await?);
    assert_eq!(got.len(), 32);
    assert!(dense(&got, 1));
    assert_eq!(tagged(&got, "x"), (0..30).collect::<Vec<u64>>());
    Ok(())
}

#[tokio::test]
async fn a_finished_run_closes_the_stream_after_its_terminal_item() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::silent();
    let run = start(&pool, &scope, request("a", "A")).await?;
    append(&pool, run.id, 0, "c", 0, 2).await?;
    finish(&pool, run.id, "failed").await?;
    let mut following =
        follow(&pool, &signals, &scope, run.id, FollowFrom::After(0), config(POLL)).await?;
    let items = drain(&mut following).await?;
    assert_eq!(items.len(), 4);
    assert!(items.last().is_some_and(|item| item.is_terminal()));
    let mut again = follow(
        &pool,
        &signals,
        &scope,
        run.id,
        FollowFrom::After(items.len() as u64),
        config(POLL),
    )
    .await?;
    assert!(drain(&mut again).await?.is_empty());
    let mut head = follow(&pool, &signals, &scope, run.id, FollowFrom::Head, config(POLL)).await?;
    assert!(drain(&mut head).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_live_run_keeps_the_stream_open_until_it_finishes() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let signals = Signals::listen(&pool);
    let run = start(&pool, &scope, request("a", "A")).await?;
    let mut following =
        follow(&pool, &signals, &scope, run.id, FollowFrom::Head, config(POLL)).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), following.next())
            .await
            .is_err()
    );
    append(&pool, run.id, 0, "l", 0, 2).await?;
    finish(&pool, run.id, "success").await?;
    let items = drain(&mut following).await?;
    assert_eq!(items.iter().map(|item| item.seq).collect::<Vec<_>>(), vec![2, 3, 4]);
    Ok(())
}
