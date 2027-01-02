use sqlx::{Postgres, Transaction};

use super::blobs::{BlobError, RunScope};

pub(crate) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
    oversized: &[(String, u64)],
    limit: u64,
) -> Result<(), BlobError> {
    if oversized.len() > 10_000 {
        return Err(BlobError::InvalidEntry);
    }
    let limit = i64::try_from(limit).map_err(|_| BlobError::InvalidEntry)?;
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT f.stream_head FROM flow.run f JOIN public.scarlett_api_runs a
         ON a.run_id=f.run_id AND a.project_id=f.project_id
         WHERE a.org=$1 AND a.project_id=$2 AND a.run_id=$3 FOR UPDATE OF f",
    ).bind(run.org).bind(run.project).bind(run.run_id).fetch_optional(&mut **tx).await?;
    if found.is_none() {
        return Err(BlobError::RunNotFound);
    }
    for (path, size) in oversized {
        let size = i64::try_from(*size).map_err(|_| BlobError::InvalidEntry)?;
        if path.is_empty() || path.len() > 1024 || size <= limit {
            return Err(BlobError::InvalidEntry);
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.scarlett_artifact_size_notices
             WHERE run_id=$1 AND path=$2 AND size_bytes=$3 AND limit_bytes=$4)",
        ).bind(run.run_id).bind(path).bind(size).bind(limit).fetch_one(&mut **tx).await?;
        if exists { continue; }
        let position: i64 = sqlx::query_scalar(
            "UPDATE flow.run SET stream_head=stream_head+1 WHERE run_id=$1 RETURNING stream_head",
        ).bind(run.run_id).fetch_one(&mut **tx).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_artifact_size_notices
             (run_id,path,size_bytes,limit_bytes,stream_seq) VALUES ($1,$2,$3,$4,$5)",
        ).bind(run.run_id).bind(path).bind(size).bind(limit).bind(position).execute(&mut **tx).await?;
    }
    Ok(())
}

pub(crate) fn message(path: &str, size: i64, limit: i64) -> String {
    let escaped: String = path.chars().flat_map(char::escape_default).collect();
    format!("Artifact '{escaped}' is {size} bytes and exceeds the size limit of {limit} bytes")
}
