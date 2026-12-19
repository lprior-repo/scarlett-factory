use reqwest::Response;
use rig_core::http_client::framing::SseFramer;
use rig_reqwest::reqwest;
use serde_json::Value;

use super::{Check, Failure, Reply, read_chunks};

const MAX_REPLY_UNITS: usize = 4_000;

#[derive(Default)]
struct Stream {
    reply: String,
    reply_units: usize,
    finish: Option<&'static str>,
    refusal: bool,
}

pub(super) async fn read(response: &mut Response, check: &Check) -> Result<Reply, Failure> {
    let mut stream = Stream::default();
    let mut framer = SseFramer::with_limit(super::MAX_BYTES);
    let mut end = End::Finished;
    let mut invalid = None;
    read_chunks(response, |chunk, over_limit| {
        if over_limit {
            end = End::BodyCap;
            return false;
        }
        match stream.ingest(&mut framer, chunk) {
            Ok(true) => {
                end = End::ReplyCap;
                false
            }
            Ok(false) => true,
            Err(detail) => {
                invalid = Some(detail);
                false
            }
        }
    })
    .await
    .map_err(|err| check.network(&err, true))?;
    if let Some(detail) = invalid {
        return Err(stream_failure(check, detail));
    }
    stream.complete(check, end)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Finished,
    ReplyCap,
    BodyCap,
}

fn stream_failure(check: &Check, detail: String) -> Failure {
    Failure {
        detail: check.secrets.stream_detail(&detail),
        ..check.failure(
            "invalid_response",
            format!(
                "The answer from {} is not an OpenAI-compatible stream",
                check.url
            ),
        )
    }
}

impl Stream {
    fn ingest(&mut self, framer: &mut SseFramer, bytes: &[u8]) -> Result<bool, String> {
        for event in framer.push(bytes) {
            if self.advance(&event.map_err(|error| error.to_string())?.data)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn advance(&mut self, event: &str) -> Result<bool, String> {
        if event == "[DONE]" {
            return Ok(false);
        }
        let value: Value = serde_json::from_str(event).map_err(|_| event.to_owned())?;
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            return Err(error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
                .or_else(|| value.get("message").and_then(Value::as_str))
                .map_or_else(|| value.to_string(), str::to_owned));
        }
        let choices = value
            .get("choices")
            .and_then(Value::as_array)
            .ok_or_else(|| value.to_string())?;
        if !choices.iter().all(valid_choice) {
            return Err(value.to_string());
        }
        let Some(choice) = choices.first() else {
            return Ok(false);
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(finish_reason(reason));
        }
        let Some(delta) = choice.get("delta") else {
            return Ok(false);
        };
        let content = delta.get("content");
        if let Some(text) = content.and_then(Value::as_str)
            && self.push_reply(text)
        {
            return Ok(true);
        }
        if let Some(parts) = content.and_then(Value::as_array)
            && parts
                .iter()
                .filter_map(text_part)
                .any(|text| self.push_reply(text))
        {
            return Ok(true);
        }
        if let Some(refusal) = delta
            .get("refusal")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.refusal = true;
            return Ok(self.push_reply(refusal));
        }
        Ok(false)
    }

    fn push_reply(&mut self, text: &str) -> bool {
        self.reply.push_str(text);
        self.reply_units = self.reply_units.saturating_add(text.encode_utf16().count());
        self.reply_units >= MAX_REPLY_UNITS
    }

    fn complete(self, check: &Check, end: End) -> Result<Reply, Failure> {
        if end == End::BodyCap && self.reply.is_empty() {
            return Err(check.failure(
                "invalid_response",
                format!("The answer from {} passed 2 MB without any text", check.url),
            ));
        }
        if end == End::Finished && self.finish.is_none() {
            return Err(stream_failure(
                check,
                "Response stream ended without a finish reason.".to_owned(),
            ));
        }
        let finish_reason = if end == End::Finished {
            match self.finish {
                Some("stop") if self.refusal => Some("content-filter"),
                reason => reason,
            }
        } else {
            None
        };
        Ok(Reply {
            reply: check.secrets.safe_reply(&self.reply, end != End::Finished),
            finish_reason,
        })
    }
}

#[test]
fn probe_handles_split_sse_and_distinguishes_null_from_provider_errors() {
    let mut stream = Stream::default();
    let mut framer = SseFramer::new();
    let body = "\u{feff}data: {\"error\":null,\r\ndata: \"choices\":[{\"delta\":{\"content\":\"yes\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    for byte in body.as_bytes().chunks(1) {
        assert_eq!(stream.ingest(&mut framer, byte), Ok(false));
    }
    assert_eq!(stream.reply, "yes");
    assert_eq!(stream.finish, Some("stop"));
    assert_eq!(
        stream.ingest(
            &mut framer,
            b"data: {\"error\":{\"message\":\"unavailable\"}}\n\n"
        ),
        Err("unavailable".to_owned())
    );
}

fn valid_choice(choice: &Value) -> bool {
    choice.is_object()
        && choice
            .get("finish_reason")
            .is_none_or(|reason| reason.is_null() || reason.is_string())
        && choice
            .get("delta")
            .is_none_or(|delta| delta.is_null() || valid_delta(delta))
}

fn valid_delta(delta: &Value) -> bool {
    delta.is_object()
        && delta
            .get("role")
            .is_none_or(|role| role.is_null() || matches!(role.as_str(), Some("assistant" | "")))
        && ["reasoning_content", "reasoning"].iter().all(|field| {
            delta
                .get(field)
                .is_none_or(|value| value.is_null() || value.is_string())
        })
        && delta.get("content").is_none_or(|value| {
            value.is_null()
                || value.is_string()
                || value.as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .all(|part| part.get("type").is_some_and(Value::is_string))
                })
        })
}

fn text_part(part: &Value) -> Option<&str> {
    (part.get("type")?.as_str()? == "text")
        .then(|| part.get("text").and_then(Value::as_str))
        .flatten()
}

fn finish_reason(raw: &str) -> &'static str {
    match raw {
        "stop" => "stop",
        "length" => "length",
        "content_filter" => "content-filter",
        "function_call" | "tool_calls" => "tool-calls",
        _ => "other",
    }
}
