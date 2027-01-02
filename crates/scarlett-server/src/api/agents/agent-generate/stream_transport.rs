use super::*;

pub(super) async fn drain_relay<T>(
    mut chunks: impl futures_util::Stream<Item = T> + Unpin,
    tx: tokio::sync::mpsc::Sender<T>,
    idle: std::time::Duration,
) {
    let mut output = Some(tx);
    while let Ok(Some(chunk)) = tokio::time::timeout(idle, chunks.next()).await {
        if let Some(tx) = &output
            && (tx.is_closed()
                || !matches!(tokio::time::timeout(idle, tx.send(chunk)).await, Ok(Ok(()))))
        {
            output = None;
        }
    }
}

pub(in crate::units) async fn relay(input: RelayInput<'_>, pacing: Option<super::super::stream_pacing::Pacing>, batching: Option<super::super::stream_batch::StreamBatch>) -> Response {
    let headers = input.headers;
    let relay = start_relay(input);
    let chunks = stream::unfold(
        Some(relay),
        |state| async move { Some(state?.next().await) },
    )
    .filter_map(|chunk| {
        future::ready(match chunk {
            Ok(chunk) if chunk.is_empty() => None,
            chunk => Some(chunk),
        })
    });
    let mut chunks = Box::pin(chunks);
    let first = match chunks.next().await.unwrap_or(Err(StreamFailure::Invalid)) {
        Ok(chunk) => chunk,
        Err(error) => {
            let status = match error {
                StreamFailure::Storage => StatusCode::INTERNAL_SERVER_ERROR,
                StreamFailure::Transport | StreamFailure::Invalid => StatusCode::BAD_GATEWAY,
            };
            return native_json(status, json!({"error":error.message()}), headers);
        }
    };
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    scarlett_runtime::background::spawn(drain_relay(chunks, tx, std::time::Duration::from_secs(300)));
    let remaining = stream::unfold(rx, |mut rx| async move { Some((rx.recv().await?, rx)) });
    let chunks = stream::once(future::ready(Ok(first))).chain(remaining).map(|chunk| {
        chunk.map_err(|error| std::io::Error::other(error.message()))
    });
    let chunks: std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send>> = match pacing {
        Some(pacing) => Box::pin(pacing.apply(chunks)),
        None => Box::pin(chunks.map(|chunk| chunk.map(Bytes::from))),
    };
    let body = match batching {
        Some(batching) => Body::from_stream(batching.apply(chunks)),
        None => Body::from_stream(chunks),
    };
    let mut downstream = native_raw_json(StatusCode::OK, body, headers);
    downstream.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    downstream
}

#[cfg(test)]
#[tokio::test]
async fn slow_receiver_does_not_stop_the_relay() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let processed = std::cell::Cell::new(0);
    let chunks = stream::iter(0..4).inspect(|_| processed.set(processed.get() + 1));
    drain_relay(chunks, tx, std::time::Duration::ZERO).await;
    assert_eq!(processed.get(), 4);
    assert_eq!(rx.recv().await, Some(0));
    assert_eq!(rx.recv().await, None);
}
