use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use axum::body::{Body, Bytes};
use futures_util::SinkExt as _;
use futures_util::io::AsyncWriteExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufWriter;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::io::{CopyToBytes, SinkWriter};
use tokio_util::sync::PollSender;

use super::ports::{
    Artifact, ArtifactError, ArtifactSource, ArtifactStorePort, Caller, CaptureSource, RunId,
    RunProjection, archive_name_allowed,
};

const ARCHIVE_STREAM_CHANNEL_CAPACITY: usize = 8;
const ARCHIVE_WRITE_BUFFER_BYTES: usize = 64 * 1024;

pub(super) fn latest_run_artifacts(
    run_id: RunId,
    entries: Vec<Artifact>,
    projection: &RunProjection,
) -> Vec<Artifact> {
    let stage_order: HashMap<String, usize> = projection
        .stages
        .iter()
        .enumerate()
        .map(|(order, stage)| (stage.to_string(), order))
        .collect();
    let mut latest: HashMap<String, Artifact> = HashMap::new();
    let mut refused = 0_usize;
    for artifact in entries {
        if projection
            .boundary_nodes
            .iter()
            .any(|node| node == artifact.stage_id.node_id())
        {
            continue;
        }
        if !archive_name_allowed(&artifact.relative_path) {
            refused += 1;
            continue;
        }
        let rank = (
            stage_order.get(&artifact.stage_id.to_string()).copied(),
            artifact.retry,
            artifact.stage_id.to_string(),
        );
        let replace = latest.get(&artifact.relative_path).is_none_or(|existing| {
            let existing_rank = (
                stage_order.get(&existing.stage_id.to_string()).copied(),
                existing.retry,
                existing.stage_id.to_string(),
            );
            rank > existing_rank
        });
        if replace {
            latest.insert(artifact.relative_path.clone(), artifact);
        }
    }
    if refused > 0 {
        tracing::warn!(%run_id, refused, "Artifact archive refused unsafe entry names");
    }
    let mut artifacts: Vec<_> = latest.into_values().collect();
    artifacts.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    artifacts
}

#[derive(Debug, thiserror::Error)]
enum ArchiveError {
    #[error("archive output failed: {0}")]
    Io(#[from] io::Error),
    #[error("artifact read failed: {0}")]
    Store(#[from] ArtifactError),
    #[error("ZIP write failed: {0}")]
    Zip(#[from] async_zip::error::ZipError),
}

pub(super) async fn read_artifact(
    store: &Arc<dyn ArtifactStorePort>,
    caller: &Caller,
    run_id: RunId,
    artifact: &Artifact,
) -> Result<Option<Vec<u8>>, ArtifactError> {
    match &artifact.source {
        ArtifactSource::Capture(CaptureSource::Blob, hash) => {
            store.read_blob(caller, run_id, hash).await
        }
        ArtifactSource::Capture(CaptureSource::Object, hash) => {
            store.read_capture(caller, run_id, hash).await
        }
        ArtifactSource::Historical => {
            store
                .read_historical(
                    caller,
                    run_id,
                    &artifact.stage_id,
                    artifact.retry,
                    &artifact.relative_path,
                )
                .await
        }
    }
}

impl ArchiveError {
    fn stage(&self) -> &'static str {
        match self {
            Self::Io(_) => "output",
            Self::Store(_) => "storage",
            Self::Zip(_) => "encoding",
        }
    }
}

async fn write_artifact_archive<W>(
    writer: W,
    store: Arc<dyn ArtifactStorePort>,
    caller: Caller,
    run_id: RunId,
    artifacts: Vec<Artifact>,
) -> Result<(), ArchiveError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut archive = ZipFileWriter::with_tokio(writer);
    for artifact in artifacts {
        let Some(bytes) = read_artifact(&store, &caller, run_id, &artifact).await? else {
            continue;
        };
        let entry = ZipEntryBuilder::new(artifact.relative_path.into(), Compression::Deflate);
        let mut destination = archive.write_entry_stream(entry).await?;
        destination.write_all(&bytes).await?;
        destination.close().await?;
    }
    let mut writer = archive.close().await?.into_inner();
    writer.shutdown().await?;
    Ok(())
}

pub(super) fn artifact_archive_body(
    store: Arc<dyn ArtifactStorePort>,
    caller: Caller,
    run_id: RunId,
    artifacts: Vec<Artifact>,
) -> Body {
    let (sender, receiver) =
        mpsc::channel::<Result<Bytes, io::Error>>(ARCHIVE_STREAM_CHANNEL_CAPACITY);
    let error_sender = sender.clone();
    let sink = PollSender::new(sender)
        .sink_map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
        .with(|chunk: Bytes| {
            std::future::ready(Ok::<Result<Bytes, io::Error>, io::Error>(Ok(chunk)))
        });
    let writer = BufWriter::with_capacity(
        ARCHIVE_WRITE_BUFFER_BYTES,
        SinkWriter::new(CopyToBytes::new(sink)),
    );
    let producer = scarlett_runtime::background::try_spawn(async move {
        if let Err(error) = write_artifact_archive(writer, store, caller, run_id, artifacts).await {
            tracing::error!(%run_id, stage = error.stage(), "Artifact archive stream failed");
            let _ = error_sender
                .send(Err(io::Error::other("artifact archive stream failed")))
                .await;
        }
    });
    if producer.is_none() {
        return Body::from_stream(futures_util::stream::once(async {
            Err::<Bytes, _>(io::Error::new(io::ErrorKind::Interrupted, "artifact archive stopped"))
        }));
    }
    Body::from_stream(ReceiverStream::new(receiver))
}
