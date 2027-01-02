use scarlett_scrub::{Policy, Redactor};
use sqlx::{PgPool, Row};
use std::sync::LazyLock;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::Scope;

pub const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_LOG_CHUNKS: i64 = 256;
const CHUNK_BYTES: usize = 1024 * 1024;
const QUEUE_BATCHES: usize = 64;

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

static SENDER: LazyLock<mpsc::Sender<CaptureBatch>> = LazyLock::new(|| {
    let (sender, receiver) = mpsc::channel(QUEUE_BATCHES);
    tokio::spawn(async move {
        worker(receiver).await;
    });
    sender
});

pub(crate) fn enqueue(
    pool: &PgPool,
    run_id: Uuid,
    records: &[crate::flow::store::types::Record],
) {
    if records.is_empty() {
        return;
    }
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
    let _ = SENDER.try_send(batch);
}

async fn worker(mut receiver: mpsc::Receiver<CaptureBatch>) {
    while let Some(batch) = receiver.recv().await {
        let redactor = Redactor::from_env(Policy::Secrets).ok();
        let rendered = render(&batch.records, redactor.as_ref());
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
    let scope = sqlx::query(
        "SELECT org, project_id FROM public.scarlett_api_runs WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let Some(scope) = scope else {
        return Ok(());
    };
    let org: String = scope.try_get("org")?;
    let project: String = scope.try_get("project_id")?;
    let mut transaction = pool.begin().await?;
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
    let remaining = MAX_LOG_BYTES.saturating_sub(usize::try_from(used).unwrap_or(MAX_LOG_BYTES));
    let accepted = remaining.min(rendered.bytes.len());
    let mut dropped = rendered
        .dropped
        .saturating_add(rendered.bytes.len().saturating_sub(accepted));
    let chunks = rendered.bytes[..accepted].chunks(CHUNK_BYTES);
    let mut inserted = 0i64;
    for chunk in chunks {
        if next + inserted >= MAX_LOG_CHUNKS {
            dropped = dropped.saturating_add(chunk.len());
            continue;
        }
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
        let marker = format!("[scarlett: run log truncated at 16 MiB; {dropped} bytes dropped]\n");
        bytes.truncate(MAX_LOG_BYTES.saturating_sub(marker.len()));
        bytes.extend_from_slice(marker.as_bytes());
    }
    Ok(Some(bytes))
}
