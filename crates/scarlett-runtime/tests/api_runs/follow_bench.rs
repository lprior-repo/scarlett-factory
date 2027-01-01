use crate::follow_support::append;
use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{read_page, start};
use scarlett_runtime::flow::store::{codec, types::Record};
use std::time::{Duration, Instant};

fn percentile(samples: &mut [Duration], per_mille: usize) -> Duration {
    samples.sort();
    let index = (samples.len() * per_mille / 1000).min(samples.len() - 1);
    samples[index]
}

fn report(name: &str, samples: &mut [Duration]) {
    println!(
        "{name}: n={} p50={:?} p99={:?} max={:?}",
        samples.len(),
        percentile(samples, 500),
        percentile(samples, 990),
        percentile(samples, 1000)
    );
}

async fn timed_appends(
    pool: &sqlx::PgPool,
    run: uuid::Uuid,
    rounds: i64,
    first: i64,
) -> Result<(Vec<Duration>, Vec<Duration>), Box<dyn std::error::Error>> {
    let records = vec![Record {
        origin: "host".to_owned(),
        body: "{\"k\":1}".to_owned(),
    }];
    let bytes = codec::encode(&records)?;
    let mut statements = Vec::new();
    let mut commits = Vec::new();
    for round in 0..rounds {
        let mut tx = pool.begin().await?;
        let begun = Instant::now();
        sqlx::query(
            "INSERT INTO flow.record (run_id, execution, first_seq, count, body)
             VALUES ($1, 0, $2, 1, $3)",
        )
        .bind(run)
        .bind(first + round)
        .bind(&bytes)
        .execute(&mut *tx)
        .await?;
        statements.push(begun.elapsed());
        let committing = Instant::now();
        tx.commit().await?;
        commits.push(committing.elapsed());
    }
    Ok((statements, commits))
}

#[tokio::test]
async fn append_and_page_latency() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let with = start(&pool, &scope, request("with", "W")).await?;
    let base = start(&pool, &scope, request("base", "B")).await?;
    for warm in 0..50 {
        append(&pool, with.id, warm, "w", 0, 1).await?;
    }
    let (mut statements, mut commits) = timed_appends(&pool, with.id, 300, 50).await?;
    report("append with follower: statement", &mut statements);
    report("append with follower: commit", &mut commits);
    sqlx::query("ALTER TABLE flow.record DISABLE TRIGGER scarlett_api_run_stream_records")
        .execute(&pool)
        .await?;
    let (mut statements, mut commits) = timed_appends(&pool, base.id, 300, 0).await?;
    report("append base: statement", &mut statements);
    report("append base: commit", &mut commits);
    sqlx::query("ALTER TABLE flow.record ENABLE TRIGGER scarlett_api_run_stream_records")
        .execute(&pool)
        .await?;
    let mut pages = Vec::new();
    for round in 0..300_i64 {
        let after = u64::try_from(round % 300)?;
        let begun = Instant::now();
        let page = read_page(&pool, &scope, with.id, after, 100).await?;
        pages.push(begun.elapsed());
        assert!(!page.items.is_empty());
    }
    report("page read of 100 items", &mut pages);
    let mut single = Vec::new();
    for round in 0..300_i64 {
        let after = u64::try_from(round % 300)?;
        let begun = Instant::now();
        let page = read_page(&pool, &scope, with.id, after, 1).await?;
        single.push(begun.elapsed());
        assert_eq!(page.items.len(), 1);
    }
    report("page read of 1 item", &mut single);
    Ok(())
}
