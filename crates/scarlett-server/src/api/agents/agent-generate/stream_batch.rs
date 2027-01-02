use std::{io, time::Duration};

use axum::body::Bytes;
use futures_util::{Stream, StreamExt, stream};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StreamBatch {
    max_parts: usize,
    max_delay_ms: u64,
}

impl StreamBatch {
    pub(super) fn parse(input: &Value) -> Result<Option<Self>, &'static str> {
        let Some(value) = input.get("batchStream") else { return Ok(None) };
        let error = "Expected maxParts (1-64) and maxDelayMs (1-1000)";
        let batch = Self::deserialize(value).map_err(|_| error)?;
        if !(1..=64).contains(&batch.max_parts) || !(1..=1000).contains(&batch.max_delay_ms) {
            return Err(error);
        }
        Ok(Some(batch))
    }

    pub(super) fn apply(
        self,
        chunks: impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
        let chunks = Box::pin(chunks);
        stream::unfold((chunks, None, false), move |(mut chunks, mut pending, mut ended)| async move {
            if ended && pending.is_none() { return None; }
            let first = match pending.take() {
                Some(item) => item,
                None => match chunks.next().await { Some(item) => item, None => return None },
            };
            let mut buffer = match first {
                Ok(bytes) if !boundary(&bytes) && bytes.len() <= 262_144 => bytes.to_vec(),
                item => return Some((item, (chunks, pending, ended))),
            };
            let deadline = tokio::time::Instant::now() + Duration::from_millis(self.max_delay_ms);
            for _ in 1..self.max_parts {
                match tokio::time::timeout_at(deadline, chunks.next()).await {
                    Ok(Some(Ok(bytes))) if !boundary(&bytes) && buffer.len().saturating_add(bytes.len()) <= 262_144 => buffer.extend_from_slice(&bytes),
                    Ok(Some(item)) => { pending = Some(item); break; }
                    Ok(None) => { ended = true; break; }
                    Err(_) => break,
                }
            }
            Some((Ok(Bytes::from(buffer)), (chunks, pending, ended)))
        })
    }
}

fn boundary(bytes: &Bytes) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return true };
    text.lines().filter_map(|line| line.strip_prefix("data: ")).any(|line| {
        if line == "[DONE]" { return true; }
        let Ok(value) = serde_json::from_str::<Value>(line) else { return true };
        !matches!(value["type"].as_str(), Some("text-delta"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn batches_text_before_terminal_and_preserves_error() {
        let batch = StreamBatch::parse(&serde_json::json!({"batchStream":{"maxParts":4,"maxDelayMs":100}})).ok().flatten();
        let Some(batch) = batch else { panic!("valid batch") };
        let text = |value: &str| Bytes::from(format!("data: {{\"type\":\"text-delta\",\"payload\":{{\"text\":\"{value}\"}}}}\n\n"));
        let terminal = Bytes::from_static(b"data: {\"type\":\"finish\"}\n\n");
        let input = stream::iter(vec![Ok(text("a")), Ok(text("b")), Ok(terminal.clone()), Err(io::Error::other("interrupted"))]);
        let output: Vec<_> = batch.apply(input).collect().await;
        assert_eq!(output.len(), 3);
        let joined = output[0].as_ref().map(|value| String::from_utf8_lossy(value).into_owned());
        assert!(joined.is_ok_and(|value| value.contains("\"a\"") && value.contains("\"b\"")));
        assert_eq!(output[1].as_ref().ok(), Some(&terminal));
        assert!(output[2].is_err());
    }
}
