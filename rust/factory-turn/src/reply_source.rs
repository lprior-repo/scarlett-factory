//! One model reply per turn step, from either a unary or a streamed provider.
//!
//! The turn loop asks a [`ReplySource`] for the reply to a request. Unary
//! providers answer directly; a [`Streamed`] source reads the provider's body
//! as it arrives, reports each event to a [`StepObserver`], and yields the same
//! [`ProviderReply`] a unary call would.

use futures_util::StreamExt;
use serde_json::Value;

use crate::FactoryError;
use crate::provider::{
    AsyncProvider, ProviderReply, StreamedReply, StreamingProvider, WireRequest,
};
use crate::responses_stream::StreamReducer;
use crate::step_observer::StepObserver;

/// Produces the reply to one model request.
pub trait ReplySource {
    fn reply(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send;
}

impl<P: AsyncProvider> ReplySource for P {
    fn reply(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send {
        self.send(request)
    }
}

/// A [`StreamingProvider`] read as a reply, with each event reported to `observer`.
pub struct Streamed<'a, S, O> {
    pub provider: &'a S,
    pub observer: &'a O,
}

impl<S, O> ReplySource for Streamed<'_, S, O>
where
    S: StreamingProvider + Sync,
    O: StepObserver + Sync,
{
    async fn reply(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let StreamedReply { status, mut body } = self.provider.send_stream(request).await?;
        if !(200..300).contains(&status) {
            let mut bytes = Vec::new();
            while let Some(chunk) = body.next().await {
                bytes.extend_from_slice(&chunk?);
            }
            let body = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
            return Ok(ProviderReply {
                status,
                body,
                raw: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        let mut reducer = StreamReducer::new();
        let mut raw = Vec::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            raw.extend_from_slice(&chunk);
            reducer.push(&chunk, self.observer)?;
        }
        Ok(ProviderReply {
            status,
            body: reducer.finish(self.observer),
            raw: String::from_utf8_lossy(&raw).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bytes::Bytes;
    use futures_util::stream;
    use serde_json::json;

    use super::*;
    use crate::provider::BodyStream;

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
    async fn streamed_error_status_returns_parsed_body_without_events() -> Result<(), FactoryError>
    {
        let provider = Chunked {
            status: 429,
            chunks: vec![b"{\"error\":{\"message\":\"slow down\"}}"],
        };
        let observer = Events::default();
        let source = Streamed {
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
}
