use std::{io, time::Duration};

use axum::body::Bytes;
use futures_util::{Stream, StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Pacing {
    chunk_chars: usize,
    delay_ms: u64,
}

impl Pacing {
    pub(super) fn parse(input: &Value) -> Result<Option<Self>, &'static str> {
        let Some(value) = input.get("smoothStream") else { return Ok(None) };
        let error = "Expected chunkChars (1–256) and delayMs (0–100)";
        let pacing = Self::deserialize(value).map_err(|_| error)?;
        if !(1..=256).contains(&pacing.chunk_chars) || pacing.delay_ms > 100 {
            return Err(error);
        }
        Ok(Some(pacing))
    }

    pub(super) fn apply(
        self,
        chunks: impl Stream<Item = Result<String, io::Error>> + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
        let chunks = Box::pin(chunks);
        stream::unfold((chunks, Batch::default(), false), move |(mut chunks, mut batch, mut paced)| async move {
            while batch.exhausted() {
                match chunks.next().await? {
                    Ok(chunk) => batch = Batch { chunk, ..Batch::default() },
                    Err(error) => return Some((Err(error), (chunks, batch, paced))),
                }
            }
            let (frame, text) = batch.next(self.chunk_chars)?;
            if text && paced && self.delay_ms != 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            paced = text;
            Some((Ok(frame), (chunks, batch, paced)))
        })
    }
}

#[derive(Default)]
struct Batch {
    chunk: String,
    offset: usize,
    delta: Option<Delta>,
}

struct Delta {
    event: Value,
    text: String,
    offset: usize,
}

impl Batch {
    fn exhausted(&self) -> bool {
        self.delta.is_none() && self.offset == self.chunk.len()
    }

    fn next(&mut self, chars: usize) -> Option<(Bytes, bool)> {
        if self.delta.is_none() {
            let rest = self.chunk.get(self.offset..)?;
            let end = rest.find("

").map_or(rest.len(), |end| end + 2);
            let frame = rest.get(..end)?;
            self.offset += end;
            self.delta = parse_delta(frame);
            if self.delta.is_none() {
                return Some((Bytes::copy_from_slice(frame.as_bytes()), false));
            }
        }
        let delta = self.delta.as_mut()?;
        let rest = delta.text.get(delta.offset..)?;
        let end = rest.char_indices().nth(chars).map_or(rest.len(), |(end, _)| end);
        delta.event["payload"]["text"] = json!(rest.get(..end)?);
        delta.offset += end;
        let mut frame = String::new();
        super::stream::event_ref(&mut frame, &delta.event);
        if delta.offset == delta.text.len() {
            self.delta = None;
        }
        Some((Bytes::from(frame), true))
    }
}

fn parse_delta(frame: &str) -> Option<Delta> {
    let mut event: Value = serde_json::from_str(frame.strip_prefix("data: ")?).ok()?;
    if event["type"] != "text-delta" {
        return None;
    }
    let Value::String(text) = event["payload"]["text"].take() else { return None };
    Some(Delta { event, text, offset: 0 })
}
