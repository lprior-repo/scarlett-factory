use super::*;

#[derive(Default)]
pub(super) struct ChatState {
    id: Value,
    text: String,
    usage: Value,
    finish_reason: Option<String>,
}

impl ChatState {
    pub(super) fn finish(&mut self) -> Progress {
        if self.finish_reason.is_none() && self.text.is_empty() {
            return invalid();
        }
        ControlFlow::Break(End::Complete(Completion::Messages {
            response: json!({"id":self.id,"usage":self.usage,"choices":[{"finish_reason":self.finish_reason}]}),
            text: std::mem::take(&mut self.text),
        }))
    }

    pub(super) fn event(&mut self, data: String, projection: &mut Projection, out: &mut String) -> Progress {
        if data.trim() == "[DONE]" {
            return self.finish();
        }
        let Ok(mut frame) = serde_json::from_str::<Value>(&data) else {
            return invalid();
        };
        if frame["id"].is_string() {
            self.id = frame["id"].take();
        }
        let usage = frame["usage"].is_object();
        if usage {
            self.usage = frame["usage"].take();
        }
        let Some(choices) = frame["choices"].as_array() else {
            return invalid();
        };
        if choices.is_empty() && usage {
            return ControlFlow::Continue(());
        }
        let Some(choice) = choices.first() else {
            return invalid();
        };
        let delta = &choice["delta"];
        if self.finish_reason.is_some()
            || !delta.is_object()
            || text_completion::has_tool_calls(delta)
        {
            return invalid();
        }
        let offset = self.text.len();
        match &delta["content"] {
            Value::Null => {}
            Value::String(text) => self.text.push_str(text),
            Value::Array(parts) => {
                for part in parts {
                    match part["type"].as_str() {
                        Some("text") => {
                            let Some(text) = part["text"].as_str() else {
                                return invalid();
                            };
                            self.text.push_str(text);
                        }
                        Some("image_url" | "reference") => {}
                        _ => return invalid(),
                    }
                }
            }
            _ => return invalid(),
        }
        if self.text.len() > offset {
            let id = match projection.provider {
                AgentProvider::Chat(super::super::ChatProvider::OpenRouter) => self
                    .id
                    .as_str()
                    .map_or(TextPartId::Generated, TextPartId::Provider),
                AgentProvider::Chat(super::super::ChatProvider::Mistral) => TextPartId::Generated,
                _ => TextPartId::Provider("txt-0"),
            };
            projection.text(out, id, &self.text[offset..]);
        }
        if !choice["finish_reason"].is_null() {
            let Some(reason) = choice["finish_reason"].as_str() else {
                return invalid();
            };
            self.finish_reason = Some(reason.to_owned());
        }
        ControlFlow::Continue(())
    }
}
