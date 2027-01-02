use super::{MAX_PAYLOAD_BYTES, Response, UNCERTAIN, Value};
use crate::flow::steps::worker;

#[derive(Default)]
struct Completion {
    text: String,
    model: Value,
    usage: Value,
}

impl Completion {
    fn line(&mut self, line: &[u8]) -> Result<bool, &'static str> {
        let Some(data) = line.strip_prefix(b"data:") else { return Ok(false) };
        let data = data.trim_ascii();
        if data == b"[DONE]" { return Ok(true); }
        if data.is_empty() { return Ok(false); }
        let mut event: Value = serde_json::from_slice(data).map_err(|_| "model_response")?;
        if !event["error"].is_null() { return Err("model_failed"); }
        if event["model"].is_string() { self.model = event["model"].take(); }
        if event["usage"].is_object() { self.usage = event["usage"].take(); }
        if let Some(text) = event.pointer("/choices/0/delta/content").and_then(Value::as_str)
            && !text.is_empty()
        {
            self.text.push_str(text);
            worker::output();
        }
        Ok(false)
    }

    fn finish(self) -> Value {
        serde_json::json!({"choices":[{"message":{"content":self.text}}],"model":self.model,"usage":self.usage})
    }
}

pub(super) async fn read(mut response: Response) -> Result<Value, &'static str> {
    let mut completion = Completion::default();
    let mut pending = Vec::new();
    let mut left = MAX_PAYLOAD_BYTES;
    while let Some(chunk) = response.chunk().await.map_err(|_| UNCERTAIN)? {
        left = left.checked_sub(chunk.len()).ok_or("output_limit")?;
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            pending.extend_from_slice(part);
            if pending.last() == Some(&b'\n') {
                if completion.line(&pending)? { return Ok(completion.finish()); }
                pending.clear();
            }
        }
    }
    if completion.line(&pending)? { Ok(completion.finish()) } else { Err(UNCERTAIN) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_content_keeps_order_and_usage_without_counting_keepalives() -> Result<(), &'static str> {
        let mut response = Completion::default();
        assert!(!response.line(b": ping")?);
        assert!(!response.line(br#"data: {"choices":[{"delta":{"content":"good "}}]}"#)?);
        assert!(!response.line(br#"data: {"choices":[{"delta":{"content":"day"}}]}"#)?);
        assert!(!response.line(br#"data: {"usage":{"total_tokens":7}}"#)?);
        assert!(response.line(b"data: [DONE]\r\n")?);
        let body = response.finish();
        assert_eq!(body["choices"][0]["message"]["content"], "good day");
        assert_eq!(body["usage"]["total_tokens"], 7);
        Ok(())
    }
}
