use std::future::Future;

const FIRST_MESSAGE_WARNING: &str =
    "[Factory first-message capture] Unable to persist first message time.";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FirstMessageCapture {
    seen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMessage<'a> {
    pub role: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstMessageCaptureError {
    MissingMessage,
}

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct FirstMessageCaptureEffect {
    _private: (),
}

impl FirstMessageCapture {
    pub const fn new() -> Self {
        Self { seen: false }
    }

    pub fn observe(
        &mut self,
        event_type: Option<&str>,
        message: Option<SessionMessage<'_>>,
    ) -> Result<Option<FirstMessageCaptureEffect>, FirstMessageCaptureError> {
        if self.seen || event_type != Some("message_start") {
            return Ok(None);
        }
        let message = message.ok_or(FirstMessageCaptureError::MissingMessage)?;
        Ok(self.message_started(message.role))
    }

    pub fn message_started(&mut self, role: Option<&str>) -> Option<FirstMessageCaptureEffect> {
        if self.seen || !matches!(role, Some("user" | "assistant")) {
            return None;
        }
        self.seen = true;
        Some(FirstMessageCaptureEffect { _private: () })
    }
}

pub fn execute_first_message_capture<'a, F, E>(
    _effect: FirstMessageCaptureEffect,
    unsubscribe: impl FnOnce(),
    read_session_id: impl FnOnce() -> Option<&'a str>,
    mark_first_message: impl FnOnce(Option<&'a str>) -> F,
    warn: impl FnOnce(&'static str, E) + Send,
) -> impl Future<Output = ()> + Send
where
    F: Future<Output = Result<(), E>> + Send,
{
    unsubscribe();
    let pending_write = mark_first_message(read_session_id());
    crate::sessions::warn_on_persist_failure(pending_write, FIRST_MESSAGE_WARNING, warn)
}
