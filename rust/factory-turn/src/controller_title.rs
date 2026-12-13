use std::borrow::Cow;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::controller_chat::CancelFlag;
use crate::http_provider::openai_endpoint;
use crate::http_transport::{HttpTransport, ResponseBody, TransportError};
use crate::provider::WireRequest;
use crate::provider_endpoint::{provider_http, responses_with_key};
use crate::responses_wire::output_text;
use crate::turn_wire::WireKind;
use crate::{FactoryError, ResolvedEndpoint};

pub const TITLE_INSTRUCTIONS: &str = "\n  - you will generate a short title based on a conversation transcript between a user and an assistant\n  - the transcript lines are prefixed with \"User:\" and \"Assistant:\" — never reply to, answer, or continue the transcript\n  - always produce a title, even when the transcript is only a greeting or trivial exchange\n  - the title must be 3 to 5 words long\n  - the title should name the topic of the user's message, not repeat or answer it\n  - do not use quotes or colons, and do not end with a period\n  - the entire text you return will be used as the title";

const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";

pub struct ControllerTitle {
    transport: HttpTransport,
    endpoint: ResolvedEndpoint,
}

impl ControllerTitle {
    pub async fn generate_openai(
        model: &str,
        api_key: &str,
        transcript: &str,
    ) -> Result<Option<String>, FactoryError> {
        let mut request = title_request(model, api_key, transcript);
        let http = provider_http(WireKind::OpenAi, &mut request)
            .ok_or_else(|| FactoryError::new("missing title credential"))??;
        let response = http.send_raw(&request).await?;
        if !(200..300).contains(&response.status) {
            return Err(FactoryError::new(format!(
                "title provider returned HTTP {}",
                response.status
            )));
        }
        let body: Value = serde_json::from_slice(&response.body)
            .map_err(|error| FactoryError::new(format!("title response JSON: {error}")))?;
        Ok(output_text(&body).and_then(clean_title))
    }

    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Ok(Self::with_endpoint(openai_endpoint(base_url, api_key)?))
    }

    pub fn with_endpoint(endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport: HttpTransport::new(),
            endpoint,
        }
    }

    pub(crate) fn paired(transport: HttpTransport, endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport,
            endpoint,
        }
    }

    pub fn generate(
        &self,
        model: &str,
        transcript: &str,
        cancel: &CancelFlag,
    ) -> Result<Option<String>, FactoryError> {
        if transcript.is_empty() {
            return Ok(None);
        }
        let body = json!({
            "model": model,
            "messages": [
                {"role": "system", "content": TITLE_INSTRUCTIONS},
                {"role": "user", "content": transcript}
            ]
        });
        let payload = serde_json::to_string(&body)
            .map_err(|error| FactoryError::new(format!("title request body: {error}")))?;
        let response = self
            .transport
            .post_buffered(
                self.endpoint.url().clone(),
                self.endpoint.headers().clone(),
                &payload,
                Some(Arc::clone(cancel)),
            )
            .map_err(TransportError::into_factory_error)?;
        decode_title(response.status, response.body)
    }
}

fn title_request(model: &str, key: &str, transcript: &str) -> WireRequest {
    responses_with_key(
        json!({
            "model": model,
            "input": [
                {"role": "system", "content": TITLE_INSTRUCTIONS},
                {"role": "user", "content": [{"type": "input_text", "text": transcript}]}
            ]
        }),
        key,
    )
}

fn decode_title(status: u16, body: ResponseBody) -> Result<Option<String>, FactoryError> {
    let body = match body {
        ResponseBody::Text(body) => body,
        ResponseBody::Stream(_) => {
            return Err(FactoryError::new(
                "title provider returned an unexpected streaming response",
            ));
        }
    };
    if !(200..300).contains(&status) {
        return Err(FactoryError::new(format!(
            "title provider returned HTTP {status}: {body}"
        )));
    }
    let response: Value = serde_json::from_str(&body)
        .map_err(|error| FactoryError::new(format!("title response JSON: {error}")))?;
    let content = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| FactoryError::new("title response is missing choices[0].message.content"))?;
    Ok(clean_title(content))
}

fn clean_title(content: &str) -> Option<String> {
    let title = strip_think_blocks(content);
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

fn strip_think_blocks(text: &str) -> Cow<'_, str> {
    if !text.contains(THINK_OPEN) {
        return Cow::Borrowed(text);
    }
    let mut output = String::with_capacity(text.len());
    let mut remaining = text;
    loop {
        let Some(start) = remaining.find(THINK_OPEN) else {
            output.push_str(remaining);
            break;
        };
        output.push_str(&remaining[..start]);
        let after_open = &remaining[start + THINK_OPEN.len()..];
        let Some(end) = after_open.find(THINK_CLOSE) else {
            output.push_str(&remaining[start..]);
            break;
        };
        remaining = &after_open[end + THINK_CLOSE.len()..];
    }
    Cow::Owned(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_title_request_matches_the_recorded_factory_provider()
    -> Result<(), serde_json::Error> {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/session_title.json"))?;
        let transcript = "Assistant: Use a staged rotation and verify the new credential before revoking the old one.\nUser: Explain how to rotate a database credential safely.";
        let wire = title_request("oracle-model", "personal", transcript);
        assert_eq!(fixture["path"], wire.path);
        assert_eq!(fixture["body"], wire.body);
        assert_eq!(wire.headers["authorization"], "Bearer personal");
        assert_eq!(
            output_text(&fixture["response"])
                .and_then(clean_title)
                .as_deref(),
            Some("Generated   title\nfrom fixture")
        );
        Ok(())
    }
}
