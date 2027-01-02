use futures_util::StreamExt;
use serde_json::Value;

use crate::turn::provider::{ProviderReply, StreamedReply, StreamingProvider, WireRequest};
use crate::turn::responses_stream::StreamReducer;
use crate::turn::step_observer::StepObserver;
use crate::turn::{FactoryError, turn_wire::WireKind};

const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;

fn append_chunk(buffer: &mut Vec<u8>, chunk: &[u8]) -> Result<(), FactoryError> {
    if buffer
        .len()
        .checked_add(chunk.len())
        .is_none_or(|n| n > MAX_REPLY_BYTES)
    {
        return Err(FactoryError::new("provider reply exceeds 16 MiB"));
    }
    buffer.extend_from_slice(chunk);
    Ok(())
}

/// One provider call read as a stream and reduced to its final body.
pub struct Streamed<'a, S, O> {
    pub kind: WireKind,
    pub provider: &'a S,
    pub observer: &'a O,
}

impl<S, O> Streamed<'_, S, O>
where
    S: StreamingProvider + Sync,
    O: StepObserver + Sync,
{
    pub async fn reply(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let StreamedReply { status, mut body } = self.provider.send_stream(request).await?;
        if !(200..300).contains(&status) {
            let mut bytes = Vec::new();
            while let Some(chunk) = body.next().await {
                append_chunk(&mut bytes, &chunk?)?;
            }
            let body = match serde_json::from_slice(&bytes) {
                Ok(body) => body,
                Err(_) => Value::String(String::from_utf8_lossy(&bytes).into_owned()),
            };
            return Ok(ProviderReply {
                status,
                body,
                raw: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        let mut reducer = StreamReducer::for_provider(self.kind);
        let mut raw = Vec::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            append_chunk(&mut raw, &chunk)?;
            reducer.push(&chunk, self.observer)?;
        }
        Ok(ProviderReply {
            status,
            body: reducer.require_complete(self.observer)?,
            raw: String::from_utf8_lossy(&raw).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reply_limit_rejects_before_mutation() {
        let mut bytes = vec![0; super::MAX_REPLY_BYTES - 1];
        assert!(super::append_chunk(&mut bytes, &[1]).is_ok());
        assert!(super::append_chunk(&mut bytes, &[2]).is_err());
        assert_eq!(bytes.len(), super::MAX_REPLY_BYTES);
        assert_eq!(bytes.last(), Some(&1));
    }

    use std::sync::Mutex;

    use bytes::Bytes;
    use futures_util::stream;
    use serde_json::json;

    use super::*;
    use crate::turn::provider::BodyStream;

    struct Chunked {
        status: u16,
        chunks: Vec<&'static [u8]>,
    }

    impl StreamingProvider for Chunked {
        fn send_stream(
            &self,
            _request: &WireRequest,
        ) -> impl Future<Output = Result<StreamedReply, FactoryError>> + Send {
            let items: Vec<Result<Bytes, FactoryError>> = self
                .chunks
                .iter()
                .map(|chunk| Ok(Bytes::from_static(chunk)))
                .collect();
            let body: BodyStream = Box::pin(stream::iter(items));
            let status = self.status;
            async move { Ok(StreamedReply { status, body }) }
        }
    }

    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);

    impl StepObserver for Events {
        fn event(&self, event: &Value) {
            if let Ok(mut seen) = self.0.lock() {
                seen.push(event["type"].as_str().unwrap_or_default().to_owned());
            }
        }
    }

    fn request() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({}),
        }
    }

    #[tokio::test]
    async fn streamed_success_reduces_split_events_in_order() -> Result<(), FactoryError> {
        let provider = Chunked {
            status: 200,
            chunks: vec![
                b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
                b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\nevent: response.completed\n",
                b"data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}\n\n",
            ],
        };
        let observer = Events::default();
        let source = Streamed {
            kind: WireKind::OpenAi,
            provider: &provider,
            observer: &observer,
        };

        let reply = source.reply(&request()).await?;

        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["status"], "completed");
        let seen = observer
            .0
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        assert_eq!(
            seen,
            [
                "response.created",
                "response.output_text.delta",
                "response.completed"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn streamed_raw_preserves_multibyte_utf8_split_across_chunks() -> Result<(), FactoryError>
    {
        // "🙂" is F0 9F 99 82, split between two network chunks.
        let provider = Chunked {
            status: 200,
            chunks: vec![
                b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"\xF0\x9F",
                b"\x99\x82\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}\n\n",
            ],
        };
        let observer = Events::default();
        let source = Streamed {
            kind: WireKind::OpenAi,
            provider: &provider,
            observer: &observer,
        };

        let reply = source.reply(&request()).await?;

        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["status"], "completed");
        assert!(reply.raw.contains('\u{1F642}'));
        assert!(!reply.raw.contains('\u{FFFD}'));
        Ok(())
    }
    #[tokio::test]
    async fn streamed_incomplete_response_is_terminal_and_preserves_output()
    -> Result<(), FactoryError> {
        let fixture = include_str!("../../tests/turn/fixtures/response-incomplete.sse");
        let provider = Chunked {
            status: 200,
            chunks: vec![fixture.as_bytes()],
        };
        let observer = Events::default();
        let source = Streamed {
            kind: WireKind::OpenAi,
            provider: &provider,
            observer: &observer,
        };

        let reply = source.reply(&request()).await?;

        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["status"], "incomplete");
        assert_eq!(
            reply.body["output"][0]["content"][0]["text"],
            "partial answer"
        );
        let seen = observer
            .0
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        assert_eq!(seen.last().map(String::as_str), Some("response.incomplete"));
        assert!(!seen.iter().any(|event| event == "stream.ended"));
        Ok(())
    }

    #[tokio::test]
    async fn streamed_error_status_returns_parsed_body_without_events() -> Result<(), FactoryError>
    {
        let provider = Chunked {
            status: 429,
            chunks: vec![b"{\"error\":{\"message\":\"slow down\"}}"],
        };
        let observer = Events::default();
        let source = Streamed {
            kind: WireKind::OpenAi,
            provider: &provider,
            observer: &observer,
        };

        let reply = source.reply(&request()).await?;

        assert_eq!(reply.status, 429);
        assert_eq!(reply.body, json!({"error": {"message": "slow down"}}));
        assert!(
            observer
                .0
                .lock()
                .map(|seen| seen.is_empty())
                .unwrap_or(false)
        );
        Ok(())
    }

    #[tokio::test]
    async fn anthropic_requires_a_terminal_message() -> Result<(), FactoryError> {
        let mut provider = Chunked {status:200, chunks:vec![
            b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":7}}}\n\n",
            b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"text\":\"hel",
            b"lo\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        ]};
        let observer = Events::default();
        let source = |provider| Streamed {
            kind: WireKind::Anthropic,
            provider,
            observer: &observer,
        };
        assert!(source(&provider).reply(&request()).await.is_err());
        provider
            .chunks
            .push(b"data: {\"type\":\"message_stop\"}\n\n");
        let reply = Streamed {
            kind: WireKind::Anthropic,
            provider: &provider,
            observer: &observer,
        }
        .reply(&request())
        .await?;
        assert_eq!(
            reply.body,
            json!({"id":"msg_1","usage":{"input_tokens":7,"output_tokens":2},"stop_reason":"end_turn","stop_sequence":null,"content":[{"type":"text","text":"hello"}]})
        );
        provider.chunks.insert(3, b"data: {\"type\":\"error\"}\n\n");
        assert!(
            Streamed {
                kind: WireKind::Anthropic,
                provider: &provider,
                observer: &observer
            }
            .reply(&request())
            .await
            .is_err()
        );
        Ok(())
    }
}
