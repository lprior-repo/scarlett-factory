use scarlett_scrub::{Policy, Redactor};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::Scope;

mod identity;
pub use identity::{InvalidLogId, LogId};

pub const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;
const CHUNK_BYTES: usize = 1024 * 1024;
const QUEUE_BATCHES: usize = 64;
const MAX_LOST_RUNS: usize = 4096;

struct CaptureBatch {
    pool: PgPool,
    run_id: Uuid,
    records: Vec<CaptureRecord>,
}

struct CaptureRecord {
    origin: String,
    body: String,
}

struct Rendered {
    bytes: Vec<u8>,
    dropped: usize,
}

static LOST: LazyLock<Mutex<HashMap<Uuid, usize>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

static SENDER: LazyLock<mpsc::Sender<CaptureBatch>> = LazyLock::new(|| {
    let (sender, receiver) = mpsc::channel(QUEUE_BATCHES);
    crate::background::spawn(async move {
        worker(receiver).await;
    });
    sender
});

pub(crate) fn enqueue(pool: &PgPool, run_id: Uuid, records: &[crate::flow::store::types::Record]) {
    if records.is_empty() {
        return;
    }
    let bytes = records
        .iter()
        .map(|record| {
            record
                .origin
                .len()
                .saturating_add(record.body.len())
                .saturating_add(2)
        })
        .fold(0usize, usize::saturating_add);
    let records = records
        .iter()
        .map(|record| CaptureRecord {
            origin: record.origin.clone(),
            body: record.body.clone(),
        })
        .collect();
    let batch = CaptureBatch {
        pool: pool.clone(),
        run_id,
        records,
    };
    if SENDER.try_send(batch).is_err() {
        note_lost(run_id, bytes);
    }
}

fn note_lost(run_id: Uuid, bytes: usize) {
    let mut lost = LOST.lock().unwrap_or_else(|error| error.into_inner());
    if lost.len() >= MAX_LOST_RUNS && !lost.contains_key(&run_id) {
        return;
    }
    let entry = lost.entry(run_id).or_insert(0);
    *entry = entry.saturating_add(bytes);
}

fn take_lost(run_id: Uuid) -> usize {
    LOST.lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&run_id)
        .unwrap_or(0)
}

fn with_loss_marker(run_id: Uuid, mut records: Vec<CaptureRecord>) -> Vec<CaptureRecord> {
    let lost = take_lost(run_id);
    if lost > 0 {
        records.insert(
            0,
            CaptureRecord {
                origin: "[scarlett]".to_owned(),
                body: format!("capture queue overflow; {lost} bytes lost"),
            },
        );
    }
    records
}

async fn worker(mut receiver: mpsc::Receiver<CaptureBatch>) {
    loop {
        let batch = tokio::select! {
            biased;
            () = crate::background::stopping(), if !receiver.is_closed() => {
                receiver.close();
                continue;
            }
            batch = receiver.recv() => match batch {
                Some(batch) => batch,
                None => break,
            },
        };
        let redactor = Redactor::from_env(Policy::Secrets).ok();
        let records = with_loss_marker(batch.run_id, batch.records);
        let rendered = render(&records, redactor.as_ref());
        if let Err(error) = append(&batch.pool, batch.run_id, rendered).await {
            tracing::warn!(%error, "run log capture failed");
        }
    }
}

fn render(records: &[CaptureRecord], redactor: Option<&Redactor>) -> Rendered {
    let mut output = Vec::new();
    let mut dropped = 0usize;
    for record in records {
        let line = format!("{} {}\n", record.origin, record.body);
        let scrubbed = redactor
            .and_then(|redactor| redactor.bytes(line.as_bytes()))
            .map_or_else(|| line.into_bytes(), |bytes| bytes.to_vec());
        let available = MAX_LOG_BYTES.saturating_sub(output.len());
        let kept = available.min(scrubbed.len());
        output.extend_from_slice(&scrubbed[..kept]);
        dropped = dropped.saturating_add(scrubbed.len().saturating_sub(kept));
        if kept < scrubbed.len() {
            break;
        }
    }
    Rendered {
        bytes: output,
        dropped,
    }
}

async fn append(pool: &PgPool, run_id: Uuid, rendered: Rendered) -> Result<(), sqlx::Error> {
    append_inner(pool, run_id, rendered, None).await
}

#[cfg(test)]
async fn append_delayed(
    pool: &PgPool,
    run_id: Uuid,
    rendered: Rendered,
) -> Result<(), sqlx::Error> {
    append_inner(pool, run_id, rendered, Some(Duration::from_millis(100))).await
}

async fn append_inner(
    pool: &PgPool,
    run_id: Uuid,
    rendered: Rendered,
    delay: Option<Duration>,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let scope = sqlx::query(
        "SELECT org, project_id FROM public.scarlett_api_runs \
         WHERE run_id = $1 FOR UPDATE",
    )
    .bind(run_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(scope) = scope else {
        transaction.rollback().await?;
        return Ok(());
    };
    let org: String = scope.try_get("org")?;
    let project: String = scope.try_get("project_id")?;
    let state = sqlx::query(
        "SELECT COALESCE(MAX(chunk_seq), 0) AS next, \
         COALESCE(SUM(octet_length(bytes)), 0)::bigint AS used \
         FROM public.scarlett_api_run_logs \
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(&org)
    .bind(&project)
    .bind(run_id)
    .fetch_one(&mut *transaction)
    .await?;
    let next: i64 = state.try_get("next")?;
    let used: i64 = state.try_get("used")?;
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let remaining = MAX_LOG_BYTES.saturating_sub(usize::try_from(used).unwrap_or(MAX_LOG_BYTES));
    let accepted = remaining.min(rendered.bytes.len());
    let mut dropped = rendered
        .dropped
        .saturating_add(rendered.bytes.len().saturating_sub(accepted));
    let chunks = rendered.bytes[..accepted].chunks(CHUNK_BYTES);
    let mut inserted = 0i64;
    for chunk in chunks {
        sqlx::query(
            "INSERT INTO public.scarlett_api_run_logs \
             (org, project_id, run_id, chunk_seq, bytes) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&org)
        .bind(&project)
        .bind(run_id)
        .bind(next + inserted + 1)
        .bind(chunk)
        .execute(&mut *transaction)
        .await?;
        inserted += 1;
    }
    if dropped > 0 {
        let changed = sqlx::query(
            "UPDATE public.scarlett_api_run_logs SET \
             dropped_bytes = dropped_bytes + $4, truncated = true \
             WHERE org = $1 AND project_id = $2 AND run_id = $3 \
               AND chunk_seq = (SELECT MAX(chunk_seq) FROM public.scarlett_api_run_logs \
                                WHERE org = $1 AND project_id = $2 AND run_id = $3)",
        )
        .bind(&org)
        .bind(&project)
        .bind(run_id)
        .bind(i64::try_from(dropped).unwrap_or(i64::MAX))
        .execute(&mut *transaction)
        .await?;
        if changed.rows_affected() == 0 && !rendered.bytes.is_empty() {
            sqlx::query(
                "INSERT INTO public.scarlett_api_run_logs \
                 (org, project_id, run_id, chunk_seq, bytes, dropped_bytes, truncated) \
                 VALUES ($1, $2, $3, 1, '', $4, true)",
            )
            .bind(&org)
            .bind(&project)
            .bind(run_id)
            .bind(i64::try_from(dropped).unwrap_or(i64::MAX))
            .execute(&mut *transaction)
            .await?;
        }
    }
    transaction.commit().await
}

pub async fn read(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT l.bytes, l.dropped_bytes FROM public.scarlett_api_run_logs l \
         JOIN public.scarlett_api_runs m ON m.org = l.org AND m.project_id = l.project_id \
           AND m.run_id = l.run_id \
         WHERE l.org = $1 AND l.project_id = $2 AND l.run_id = $3 \
         ORDER BY l.chunk_seq",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    let mut dropped = 0i64;
    for row in rows {
        let chunk: Vec<u8> = row.try_get("bytes")?;
        bytes.extend_from_slice(&chunk);
        dropped = dropped.saturating_add(row.try_get("dropped_bytes")?);
    }
    if dropped > 0 {
        let marker = format!(
            "[scarlett: run log truncated at {} MiB; {dropped} bytes dropped]\n",
            MAX_LOG_BYTES / CHUNK_BYTES
        );
        bytes.truncate(MAX_LOG_BYTES.saturating_sub(marker.len()));
        bytes.extend_from_slice(marker.as_bytes());
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::*;

    struct Fixture {
        admin: PgPool,
        pool: PgPool,
        database: String,
    }

    impl Fixture {
        async fn new() -> Self {
            let url = std::env::var("SCARLETT_PG_TEST_URL")
                .expect("SCARLETT_PG_TEST_URL must name the disposable PostgreSQL database");
            let options = PgConnectOptions::from_str(&url).expect("valid PostgreSQL URL");
            assert!(
                options.get_socket().is_some()
                    || matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1")
            );
            let admin = PgPoolOptions::new()
                .max_connections(1)
                .connect_with(options.clone())
                .await
                .expect("connect PostgreSQL");
            let database = format!("scarlett_logs_{}", Uuid::new_v4().simple());
            sqlx::query(&format!("CREATE DATABASE {database}"))
                .execute(&admin)
                .await
                .expect("create database");
            let pool = PgPoolOptions::new()
                .max_connections(16)
                .connect_with(options.database(&database))
                .await
                .expect("connect database");
            crate::flow::owner::install(&pool)
                .await
                .expect("install flow schema");
            Self {
                admin,
                pool,
                database,
            }
        }

        async fn seed(&self) -> Uuid {
            let run = Uuid::new_v4();
            let project = Uuid::new_v4().to_string();
            let digest = [7_u8; 32];
            sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES ($1,'test',$2)")
                .bind(digest.as_slice())
                .bind(b"graph".as_slice())
                .execute(&self.pool)
                .await
                .expect("insert graph");
            sqlx::query(
                "INSERT INTO flow.run \
                 (run_id,shard,project_id,start_key,graph_digest,engine_version) \
                 VALUES ($1,0,$2,'concurrent',$3,1)",
            )
            .bind(run)
            .bind(&project)
            .bind(digest.as_slice())
            .execute(&self.pool)
            .await
            .expect("insert flow run");
            sqlx::query(
                "INSERT INTO public.scarlett_api_runs \
                 (org,project_id,run_id,request_digest,title) \
                 VALUES ('logs',$1,$2,$3,'concurrent')",
            )
            .bind(&project)
            .bind(run)
            .bind(digest.as_slice())
            .execute(&self.pool)
            .await
            .expect("insert API run");
            run
        }
        async fn close(self) {
            self.pool.close().await;
            sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.database))
                .execute(&self.admin)
                .await
                .expect("drop database");
            self.admin.close().await;
        }
    }

    #[test]
    fn queue_overflow_is_reported_once_in_the_next_batch() {
        let run = Uuid::new_v4();
        let records = vec![CaptureRecord {
            origin: "step".to_owned(),
            body: "hello".to_owned(),
        }];
        note_lost(run, 128);
        note_lost(run, 128);
        let marked = with_loss_marker(run, records);
        assert_eq!(marked.len(), 2);
        assert_eq!(marked[0].origin, "[scarlett]");
        assert_eq!(marked[0].body, "capture queue overflow; 256 bytes lost");
        assert_eq!(marked[1].body, "hello");
        assert_eq!(take_lost(run), 0);
        let following = with_loss_marker(run, Vec::new());
        assert!(following.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_appends_preserve_every_batch() {
        let fixture = Fixture::new().await;
        let run = fixture.seed().await;
        let first = append_delayed(
            &fixture.pool,
            run,
            Rendered {
                bytes: vec![1; 32 * 1024],
                dropped: 0,
            },
        );
        let second = append_delayed(
            &fixture.pool,
            run,
            Rendered {
                bytes: vec![2; 32 * 1024],
                dropped: 0,
            },
        );
        let (first, second) = tokio::join!(first, second);
        first.expect("first log append");
        second.expect("second log append");
        let rows = sqlx::query(
            "SELECT chunk_seq,bytes FROM public.scarlett_api_run_logs \
             WHERE run_id = $1 ORDER BY chunk_seq",
        )
        .bind(run)
        .fetch_all(&fixture.pool)
        .await
        .expect("read appended logs");
        assert_eq!(rows.len(), 2);
        let mut bodies = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let seq: i64 = row.try_get("chunk_seq").expect("chunk sequence");
            assert_eq!(seq, index as i64 + 1);
            let bytes: Vec<u8> = row.try_get("bytes").expect("chunk bytes");
            assert_eq!(bytes.len(), 32 * 1024);
            assert!(bytes.iter().all(|byte| *byte == bytes[0]));
            bodies.push(bytes[0]);
        }
        bodies.sort_unstable();
        assert_eq!(bodies, vec![1, 2]);
        fixture.close().await;
    }
}
